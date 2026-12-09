use std::rc::Rc;
use purust_core::{Func1, Func2, Value, purust_decode_code_point_bytes};
use Purs_Data_Maybe::Maybe;

#[inline]
pub fn Data_String_CodePoints__unsafeCodePointAt0(_fallback: Func1<String, i64>, s: String) -> i64 {
    let mut pos = 0usize;
    purust_decode_code_point_bytes(s.as_bytes(), &mut pos)
        .expect("unsafeCodePointAt0 on empty string")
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
    let bytes = s.as_bytes();
    if s.is_ascii() {
        return bytes
            .get(idx)
            .map_or(nothing, |&b| just(Value::Int(b as i64)));
    }
    let mut pos = 0usize;
    let mut cur = 0usize;
    while let Some(cp) = purust_decode_code_point_bytes(bytes, &mut pos) {
        if cur == idx {
            return just(Value::Int(cp));
        }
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
    let bytes = s.as_bytes();
    if s.is_ascii() {
        let mut count = 0i64;
        for &b in bytes {
            if !predicate(b as i64) {
                break;
            }
            count += 1;
        }
        return count;
    }
    let mut pos = 0usize;
    let mut count = 0i64;
    while let Some(cp) = purust_decode_code_point_bytes(bytes, &mut pos) {
        if !predicate(cp) {
            break;
        }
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

#[inline(always)]
unsafe fn write_code_point_unchecked(dst: &mut *mut u8, point: i64) {
    assert!((0..=0x10ffff).contains(&point), "Code point out of range");
    let p = point as u32;
    let ptr = *dst;
    if p < 0x80 {
        *ptr = p as u8;
        *dst = ptr.add(1);
    } else if p < 0x800 {
        *ptr = (0xC0 | (p >> 6)) as u8;
        *ptr.add(1) = (0x80 | (p & 0x3F)) as u8;
        *dst = ptr.add(2);
    } else if p <= 0xffff {
        let cp = if p >= 0xD800 { p + 0x800 } else { p };
        if cp < 0x10000 {
            *ptr = (0xE0 | (cp >> 12)) as u8;
            *ptr.add(1) = (0x80 | ((cp >> 6) & 0x3F)) as u8;
            *ptr.add(2) = (0x80 | (cp & 0x3F)) as u8;
            *dst = ptr.add(3);
        } else {
            *ptr = (0xF0 | (cp >> 18)) as u8;
            *ptr.add(1) = (0x80 | ((cp >> 12) & 0x3F)) as u8;
            *ptr.add(2) = (0x80 | ((cp >> 6) & 0x3F)) as u8;
            *ptr.add(3) = (0x80 | (cp & 0x3F)) as u8;
            *dst = ptr.add(4);
        }
    } else {
        let value = p - 0x10000;
        let hi = 0xE000 + (value >> 10);
        let lo = 0xE400 + (value & 0x3FF);
        *ptr = 0xEE;
        *ptr.add(1) = (0x80 | ((hi >> 6) & 0x3F)) as u8;
        *ptr.add(2) = (0x80 | (hi & 0x3F)) as u8;
        *ptr.add(3) = 0xEE;
        *ptr.add(4) = (0x80 | ((lo >> 6) & 0x3F)) as u8;
        *ptr.add(5) = (0x80 | (lo & 0x3F)) as u8;
        *dst = ptr.add(6);
    }
}

#[inline]
pub fn Data_String_CodePoints__fromCodePointArray(
    _singleton: Func1<i64, String>,
    points: Value,
) -> String {
    if let Value::Int32Array(ints) = points.resolve() {
        let slice = ints.as_slice();
        if slice.len() <= 4096 {
            let mut out: Vec<u8> = Vec::with_capacity(slice.len() * 6);
            unsafe {
                let base = out.as_mut_ptr();
                let mut dst = base;
                for &point in slice {
                    write_code_point_unchecked(&mut dst, point as i64);
                }
                out.set_len(dst.offset_from(base) as usize);
                return String::from_utf8_unchecked(out);
            }
        }
        let mut out: Vec<u8> = Vec::with_capacity(slice.len() * 2);
        for chunk in slice.chunks(1024) {
            out.reserve(chunk.len() * 6);
            unsafe {
                let base = out.as_mut_ptr().add(out.len());
                let mut dst = base;
                for &point in chunk {
                    write_code_point_unchecked(&mut dst, point as i64);
                }
                out.set_len(out.len() + dst.offset_from(base) as usize);
            }
        }
        return unsafe { String::from_utf8_unchecked(out) };
    }
    if let Value::IntArray(ints) = points.resolve() {
        let slice = ints.as_slice();
        if slice.len() <= 4096 {
            let mut out: Vec<u8> = Vec::with_capacity(slice.len() * 6);
            unsafe {
                let base = out.as_mut_ptr();
                let mut dst = base;
                for &point in slice {
                    write_code_point_unchecked(&mut dst, point);
                }
                out.set_len(dst.offset_from(base) as usize);
                return String::from_utf8_unchecked(out);
            }
        }
        let mut out: Vec<u8> = Vec::with_capacity(slice.len() * 2);
        for chunk in slice.chunks(1024) {
            out.reserve(chunk.len() * 6);
            unsafe {
                let base = out.as_mut_ptr().add(out.len());
                let mut dst = base;
                for &point in chunk {
                    write_code_point_unchecked(&mut dst, point);
                }
                out.set_len(out.len() + dst.offset_from(base) as usize);
            }
        }
        return unsafe { String::from_utf8_unchecked(out) };
    }
    let arr = points.unwrap_array();
    let slice = arr.as_slice();
    let mut out: Vec<u8> = Vec::with_capacity(slice.len().min(4096) * 6);
    for chunk in slice.chunks(1024) {
        out.reserve(chunk.len() * 6);
        unsafe {
            let base = out.as_mut_ptr().add(out.len());
            let mut dst = base;
            for point in chunk {
                write_code_point_unchecked(&mut dst, point.unwrap_int());
            }
            out.set_len(out.len() + dst.offset_from(base) as usize);
        }
    }
    unsafe { String::from_utf8_unchecked(out) }
}

#[inline]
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
    let bytes = s.as_bytes();
    if s.is_ascii() {
        let cps: Vec<i32> = bytes.iter().map(|&b| b as i32).collect();
        return crate::mk_int32_array(cps);
    }
    let mut cps = Vec::with_capacity(bytes.len());
    let mut pos = 0usize;
    while let Some(cp) = purust_decode_code_point_bytes(bytes, &mut pos) {
        cps.push(cp as i32);
    }
    crate::mk_int32_array(cps)
}
