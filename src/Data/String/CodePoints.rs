use std::rc::Rc;
use purust_core::{Func1, Func2, Value, purust_char_from_code_unit, purust_char_to_code_unit};
use Purs_Data_Maybe::Maybe;

// Decode one PureScript code point directly from an internal UTF-16-in-UTF-8 string
// without allocating an intermediate String. Pairs a leading surrogate only with an
// immediately following trailing surrogate; isolated units remain observable code points.
#[inline]
fn decode_code_point_at(s: &str) -> Option<(i64, usize)> {
    let bytes = s.as_bytes();
    let b0 = *bytes.first()?;
    if b0 < 0x80 {
        return Some((b0 as i64, 1));
    }
    let mut chars = s.chars();
    let c1 = chars.next()?;
    let len1 = c1.len_utf8();
    let u1 = purust_char_to_code_unit(c1);
    if (0xd800..=0xdbff).contains(&u1) {
        if let Some(c2) = chars.next() {
            let u2 = purust_char_to_code_unit(c2);
            if (0xdc00..=0xdfff).contains(&u2) {
                let cp = 0x10000 + (((u1 as i64) - 0xd800) << 10) + ((u2 as i64) - 0xdc00);
                return Some((cp, len1 + c2.len_utf8()));
            }
        }
    }
    Some((u1 as i64, len1))
}

#[inline]
pub fn Data_String_CodePoints__unsafeCodePointAt0(_fallback: Func1<String, i64>, s: String) -> i64 {
    decode_code_point_at(&s)
        .expect("unsafeCodePointAt0 on empty string")
        .0
}

pub fn Data_String_CodePoints__codePointAt(
    _fallback: Func2<i64, String, Rc<Maybe>>,
    just: Func1<Value, Rc<Maybe>>,
    nothing: Rc<Maybe>,
    _read: Func1<String, i64>,
    index: i64,
    s: String,
) -> Rc<Maybe> {
    if index < 0 {
        return nothing;
    }
    let idx = index as usize;
    if s.is_ascii() {
        return s
            .as_bytes()
            .get(idx)
            .map_or(nothing, |&b| just(Value::Int(b as i64)));
    }
    let mut pos = 0usize;
    let mut cur = 0usize;
    while let Some((cp, len)) = decode_code_point_at(&s[pos..]) {
        if cur == idx {
            return just(Value::Int(cp));
        }
        pos += len;
        cur += 1;
    }
    nothing
}

pub fn Data_String_CodePoints__countPrefix(
    _fallback: Func2<Func1<i64, bool>, String, i64>,
    _read: Func1<String, i64>,
    predicate: Func1<i64, bool>,
    s: String,
) -> i64 {
    if s.is_ascii() {
        let mut count = 0i64;
        for &b in s.as_bytes() {
            if !predicate(b as i64) {
                break;
            }
            count += 1;
        }
        return count;
    }
    let mut pos = 0usize;
    let mut count = 0i64;
    while let Some((cp, len)) = decode_code_point_at(&s[pos..]) {
        if !predicate(cp) {
            break;
        }
        pos += len;
        count += 1;
    }
    count
}

#[inline(always)]
fn push_cu_utf8(out: &mut Vec<u8>, unit: u16) {
    let mut cp = unit as u32;
    if cp < 0x80 {
        out.push(cp as u8);
    } else if cp < 0x800 {
        out.push((0xC0 | (cp >> 6)) as u8);
        out.push((0x80 | (cp & 0x3F)) as u8);
    } else {
        if cp >= 0xD800 {
            cp += 0x800;
        }
        if cp < 0x10000 {
            out.push((0xE0 | (cp >> 12)) as u8);
            out.push((0x80 | ((cp >> 6) & 0x3F)) as u8);
            out.push((0x80 | (cp & 0x3F)) as u8);
        } else {
            out.push((0xF0 | (cp >> 18)) as u8);
            out.push((0x80 | ((cp >> 12) & 0x3F)) as u8);
            out.push((0x80 | ((cp >> 6) & 0x3F)) as u8);
            out.push((0x80 | (cp & 0x3F)) as u8);
        }
    }
}

#[inline(always)]
fn append_code_point_bytes(out: &mut Vec<u8>, point: i64) {
    assert!((0..=0x10ffff).contains(&point), "Code point out of range");
    let p = point as u32;
    if p < 0x80 {
        out.push(p as u8);
    } else if p <= 0xffff {
        push_cu_utf8(out, p as u16);
    } else {
        let value = p - 0x10000;
        let hi = 0xE000 + (value >> 10);
        let lo = 0xE400 + (value & 0x3FF);
        out.extend_from_slice(&[
            0xEE,
            (0x80 | ((hi >> 6) & 0x3F)) as u8,
            (0x80 | (hi & 0x3F)) as u8,
            0xEE,
            (0x80 | ((lo >> 6) & 0x3F)) as u8,
            (0x80 | (lo & 0x3F)) as u8,
        ]);
    }
}

pub fn Data_String_CodePoints__fromCodePointArray(
    _singleton: Func1<i64, String>,
    points: Value,
) -> String {
    if let Value::IntArray(ints) = points.resolve() {
        let mut out = Vec::with_capacity(ints.len() + (ints.len() >> 1));
        for &point in ints.iter() {
            append_code_point_bytes(&mut out, point);
        }
        return unsafe { String::from_utf8_unchecked(out) };
    }
    let arr = points.unwrap_array();
    let mut out = Vec::with_capacity(arr.len() + (arr.len() >> 1));
    for point in arr.iter() {
        append_code_point_bytes(&mut out, point.unwrap_int());
    }
    unsafe { String::from_utf8_unchecked(out) }
}

pub fn Data_String_CodePoints__singleton(_fallback: Func1<i64, String>, point: i64) -> String {
    let mut out = Vec::with_capacity(6);
    append_code_point_bytes(&mut out, point);
    unsafe { String::from_utf8_unchecked(out) }
}

pub fn Data_String_CodePoints__take(
    _fallback: Func2<i64, String, String>,
    count: i64,
    s: String,
) -> String {
    purust_core::str_cp_take_owned(count, s)
}

pub fn Data_String_CodePoints__toCodePointArray(
    _fallback: Func1<String, Value>,
    _read: Func1<String, i64>,
    s: String,
) -> Value {
    if s.is_ascii() {
        let cps: Vec<i64> = s.as_bytes().iter().map(|&b| b as i64).collect();
        return crate::mk_int_array(cps);
    }
    let mut cps = Vec::with_capacity(s.len());
    let mut pos = 0usize;
    while let Some((cp, len)) = decode_code_point_at(&s[pos..]) {
        cps.push(cp);
        pos += len;
    }
    crate::mk_int_array(cps)
}
