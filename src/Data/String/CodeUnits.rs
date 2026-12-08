// Each internal Rust scalar represents exactly one PureScript UTF-16 code unit.
use std::rc::Rc;
use purust_core::{Func1, Value};
use Purs_Data_Maybe::Maybe;

type StringJust = Func1<Value, Rc<Maybe>>;

#[inline]
fn count_scalars(s: &str) -> usize {
    s.chars().count()
}

#[inline]
fn string_byte_offset(s: &str, index: usize) -> usize {
    let bytes = s.as_bytes();
    if index >= bytes.len() {
        return bytes.len();
    }
    if bytes[..index].is_ascii() {
        return index;
    }
    s.char_indices().nth(index).map_or(s.len(), |(offset, _)| offset)
}

#[inline]
pub fn Data_String_CodeUnits__charAt_fast(index: i64, s: &str) -> Option<char> {
    if index < 0 { return None; }
    let idx = index as usize;
    let bytes = s.as_bytes();
    if idx >= bytes.len() { return None; }
    if bytes[..=idx].is_ascii() {
        return Some(bytes[idx] as char);
    }
    s.chars().nth(idx)
}

pub fn Data_String_CodeUnits__charAt(just: StringJust, nothing: Rc<Maybe>, index: i64, s: String) -> Rc<Maybe> {
    Data_String_CodeUnits__charAt_fast(index, &s).map_or(nothing, |c| just(Value::Char(c)))
}

pub fn Data_String_CodeUnits__toChar(just: StringJust, nothing: Rc<Maybe>, s: String) -> Rc<Maybe> {
    let mut chars = s.chars();
    match (chars.next(), chars.next()) {
        (Some(c), None) => just(Value::Char(c)),
        _ => nothing,
    }
}

pub fn Data_String_CodeUnits__indexOf(just: StringJust, nothing: Rc<Maybe>, pattern: String, s: String) -> Rc<Maybe> {
    match purust_core::purust_str_index_of_opt(pattern.as_str(), s.as_str()) {
        Some(idx) => just(Value::Int(idx)),
        None => nothing,
    }
}

pub fn Data_String_CodeUnits__indexOfStartingAt(just: StringJust, nothing: Rc<Maybe>, pattern: String, start: i64, s: String) -> Rc<Maybe> {
    if start < 0 { return nothing; }
    let start = start as usize;
    if start == 0 {
        return match s.find(pattern.as_str()) {
            Some(found) => just(Value::Int(count_scalars(&s[..found]) as i64)),
            None => nothing,
        };
    }
    if s.is_ascii() {
        if start > s.len() { return nothing; }
        return match s[start..].find(pattern.as_str()) {
            Some(found) => just(Value::Int((start + found) as i64)),
            None => nothing,
        };
    }
    let length = count_scalars(&s);
    if start > length { return nothing; }
    let offset = string_byte_offset(&s, start);
    match s[offset..].find(pattern.as_str()) {
        Some(found) => just(Value::Int((start + count_scalars(&s[offset..offset + found])) as i64)),
        None => nothing,
    }
}

pub fn Data_String_CodeUnits__lastIndexOf(just: StringJust, nothing: Rc<Maybe>, pattern: String, s: String) -> Rc<Maybe> {
    match s.rfind(pattern.as_str()) {
        Some(found) => just(Value::Int(count_scalars(&s[..found]) as i64)),
        None => nothing,
    }
}

pub fn Data_String_CodeUnits__lastIndexOfStartingAt(just: StringJust, nothing: Rc<Maybe>, pattern: String, start: i64, s: String) -> Rc<Maybe> {
    let length = count_scalars(&s) as i64;
    let limit = start.clamp(0, length) as usize;
    if s.is_ascii() && pattern.is_ascii() {
        let pat = pattern.as_bytes();
        let hay = s.as_bytes();
        if pat.is_empty() {
            return just(Value::Int(limit as i64));
        }
        let max_start = limit.min(hay.len().saturating_sub(pat.len()));
        if hay.len() < pat.len() {
            return nothing;
        }
        for i in (0..=max_start).rev() {
            if &hay[i..i + pat.len()] == pat {
                return just(Value::Int(i as i64));
            }
        }
        return nothing;
    }
    // The bound limits the match's start, not its end; matches may overlap.
    let found = s.char_indices().map(|(offset, _)| offset).chain(std::iter::once(s.len()))
        .enumerate().take(limit + 1).filter(|(_, offset)| s[*offset..].starts_with(pattern.as_str()))
        .map(|(index, _)| index).last();
    found.map_or(nothing, |index| just(Value::Int(index as i64)))
}

#[inline]
pub fn Data_String_CodeUnits_countPrefix_ref(predicate: Func1<char, bool>, s: &str) -> i64 {
    let bytes = s.as_bytes();
    let mut i = 0usize;
    while i < bytes.len() {
        let b = bytes[i];
        if b < 0x80 {
            if !predicate(b as char) { return i as i64; }
            i += 1;
        } else {
            return i as i64 + s[i..].chars().take_while(|c| predicate(*c)).count() as i64;
        }
    }
    i as i64
}

pub fn Data_String_CodeUnits_countPrefix(predicate: Func1<char, bool>, s: String) -> i64 {
    Data_String_CodeUnits_countPrefix_ref(predicate, &s)
}

#[inline]
pub fn Data_String_CodeUnits_length(s: String) -> i64 {
    count_scalars(&s) as i64
}

pub fn Data_String_CodeUnits_singleton(c: char) -> String { c.to_string() }

pub fn Data_String_CodeUnits_fromCharArray(values: Value) -> String {
    let arr = values.unwrap_array();
    let mut out = String::with_capacity(arr.len());
    for value in arr.iter() {
        out.push(value.unwrap_char());
    }
    out
}

pub fn Data_String_CodeUnits_toCharArray(s: String) -> Value {
    let mut out = Vec::with_capacity(count_scalars(&s));
    for c in s.chars() {
        out.push(Value::Char(c));
    }
    crate::mk_array(out)
}

pub fn Data_String_CodeUnits_take(count: i64, mut s: String) -> String {
    if count <= 0 {
        return String::new();
    }
    let offset = string_byte_offset(&s, count as usize);
    s.truncate(offset);
    s
}

pub fn Data_String_CodeUnits_drop(count: i64, mut s: String) -> String {
    if count <= 0 {
        return s;
    }
    let offset = string_byte_offset(&s, count as usize);
    if offset >= s.len() {
        return String::new();
    }
    s.drain(..offset);
    s
}

pub fn Data_String_CodeUnits_slice(begin: i64, end: i64, mut s: String) -> String {
    let length = count_scalars(&s) as i64;
    let normalize = |index: i64| if index < 0 { (length + index).max(0) } else { index.min(length) };
    let start = normalize(begin) as usize;
    let stop = normalize(end) as usize;
    if stop <= start {
        return String::new();
    }
    if s.is_ascii() {
        s.truncate(stop);
        if start > 0 {
            s.drain(..start);
        }
        return s;
    }
    let start_byte = string_byte_offset(&s, start);
    let stop_byte = start_byte + string_byte_offset(&s[start_byte..], stop - start);
    s.truncate(stop_byte);
    if start_byte > 0 {
        s.drain(..start_byte);
    }
    s
}

pub fn Data_String_CodeUnits_splitAt(index: i64, s: String) -> Value {
    let offset = string_byte_offset(&s, index.max(0) as usize);
    Value::Record_after_before(perceus_ptr::PerceusPtr::new(crate::Record_after_before {
        before: Some(Value::String(s[..offset].to_owned())),
        after: Some(Value::String(s[offset..].to_owned())),
    }))
}
