// FFI implementation for Data.String.Common in Rust

pub fn Data_String_Common__localeCompare(lt: Purs_Data_Ordering::Ordering, eq: Purs_Data_Ordering::Ordering, gt: Purs_Data_Ordering::Ordering, a: String, b: String) -> Purs_Data_Ordering::Ordering {
    match a.cmp(&b) {
        std::cmp::Ordering::Less => lt,
        std::cmp::Ordering::Equal => eq,
        std::cmp::Ordering::Greater => gt,
    }
}

pub fn Data_String_Common_replace(pat: String, rep: String, s: String) -> String {
    replace_literal(&pat, &rep, &s, false)
}

pub fn Data_String_Common_replaceAll(pat: String, rep: String, s: String) -> String {
    replace_literal(&pat, &rep, &s, true)
}

// String replacement uses JavaScript's substitution tokens, even without a regex.
fn replace_literal(pattern: &str, replacement: &str, input: &str, all: bool) -> String {
    if !replacement.as_bytes().contains(&b'$') {
        return if all {
            input.replace(pattern, replacement)
        } else {
            input.replacen(pattern, replacement, 1)
        };
    }
    let mut result = String::with_capacity(input.len());
    let mut end = 0;
    for (start, matched) in input.match_indices(pattern) {
        result.push_str(&input[end..start]);
        end = start + matched.len();
        let mut chars = replacement.chars().peekable();
        while let Some(c) = chars.next() {
            if c == '$' {
                match chars.peek().copied() {
                    Some('$') => { chars.next(); result.push('$'); }
                    Some('&') => { chars.next(); result.push_str(matched); }
                    Some('`') => { chars.next(); result.push_str(&input[..start]); }
                    Some('\'') => { chars.next(); result.push_str(&input[end..]); }
                    _ => result.push('$'),
                }
            } else { result.push(c); }
        }
        if !all { break; }
    }
    result.push_str(&input[end..]);
    result
}

pub fn Data_String_Common_split(pat: String, s: String) -> crate::UnknownType {
    let parts: Vec<crate::UnknownType> = if pat.is_empty() {
        if s.is_empty() {
            vec![]
        } else if s.is_ascii() {
            let mut out = Vec::with_capacity(s.len());
            for &b in s.as_bytes() {
                let mut st = String::with_capacity(1);
                st.push(b as char);
                out.push(crate::Value::String(st));
            }
            out
        } else {
            s.chars().map(|c| crate::Value::String(c.to_string())).collect()
        }
    } else {
        s.split(&pat).map(|part| crate::Value::String(part.to_owned())).collect()
    };
    crate::mk_array(parts)
}

pub fn Data_String_Common_toLower(mut s: String) -> String {
    if s.is_ascii() {
        s.make_ascii_lowercase();
        return s;
    }
    map_unicode_case(&s, str::to_lowercase)
}

pub fn Data_String_Common_toUpper(mut s: String) -> String {
    if s.is_ascii() {
        s.make_ascii_uppercase();
        return s;
    }
    map_unicode_case(&s, str::to_uppercase)
}

// Transform complete valid runs (for contextual casing), retaining isolated units.
fn map_unicode_case(input: &str, transform: fn(&str) -> String) -> String {
    use purust_core::{purust_char_from_code_unit, purust_string_from_utf8, purust_string_to_utf16};
    let mut result = String::with_capacity(input.len());
    let mut run = String::new();
    for decoded in char::decode_utf16(purust_string_to_utf16(input)) {
        match decoded {
            Ok(c) => run.push(c),
            Err(error) => {
                result.push_str(&purust_string_from_utf8(&transform(&run)));
                run.clear();
                result.push(purust_char_from_code_unit(error.unpaired_surrogate()));
            }
        }
    }
    result.push_str(&purust_string_from_utf8(&transform(&run)));
    result
}

pub fn Data_String_Common_trim(s: String) -> String {
    s.trim_matches(|c| matches!(purust_core::purust_char_to_code_unit(c),
        0x0009..=0x000d | 0x0020 | 0x00a0 | 0x1680 | 0x2000..=0x200a |
        0x2028 | 0x2029 | 0x202f | 0x205f | 0x3000 | 0xfeff)).to_owned()
}

pub fn Data_String_Common_joinWith(sep: String, arr: crate::UnknownType) -> String {
    if let crate::Value::Array(items) = arr.resolve() {
        if items.is_empty() {
            return String::new();
        }
        let mut total = sep.len() * (items.len() - 1);
        for item in items.iter() {
            if let crate::Value::String(s) = item.resolve() {
                total += s.len();
            } else {
                let strings: Vec<String> = items.iter().map(|it| it.unwrap_string()).collect();
                return strings.join(&sep);
            }
        }
        let mut out = String::with_capacity(total);
        for (i, item) in items.iter().enumerate() {
            if i > 0 {
                out.push_str(&sep);
            }
            if let crate::Value::String(s) = item.resolve() {
                out.push_str(s);
            }
        }
        return out;
    }
    let strings: Vec<String> = arr.unwrap_array().iter().map(|item| item.unwrap_string()).collect();
    strings.join(&sep)
}
