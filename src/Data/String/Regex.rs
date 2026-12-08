use std::borrow::Cow;
use std::rc::Rc;

/// Immutable compiled regex: calls never share JavaScript's mutable lastIndex.
/// Without `u`, the engine sees one scalar per encoded UTF-16 code unit.
/// Unicode mode decodes complete code points before matching. Isolated
/// surrogates in a `u` pattern return Left; isolated surrogates in `u` input or
/// replacements raise an explicit error. They are never replaced with U+FFFD.
/// Pattern syntax and character-class behavior otherwise follow fancy-regex.
pub struct Regex {
    compiled: fancy_regex::Regex,
    fast: Option<regex_automata::meta::Regex>,
    fast_caps: perceus_ptr::CellLock<Option<regex_automata::util::captures::Captures>>,
    source: String,
    flags: String,
    is_global: bool,
    is_sticky: bool,
    is_unicode: bool,
    has_named_groups: bool,
    captures_len: usize,
}

impl Clone for Regex {
    fn clone(&self) -> Self {
        Self {
            compiled: self.compiled.clone(),
            fast: self.fast.clone(),
            fast_caps: perceus_ptr::CellLock::new(None),
            source: self.source.clone(),
            flags: self.flags.clone(),
            is_global: self.is_global,
            is_sticky: self.is_sticky,
            is_unicode: self.is_unicode,
            has_named_groups: self.has_named_groups,
            captures_len: self.captures_len,
        }
    }
}

impl Regex {
    #[inline]
    fn has(&self, flag: char) -> bool {
        self.flags.contains(flag)
    }

    #[inline]
    fn to_engine<'s>(&self, text: &'s str) -> Cow<'s, str> {
        if self.is_unicode && !text.is_ascii() {
            Cow::Owned(regex_unicode_text(text).expect(
                "Data.String.Regex: Unicode mode does not support isolated UTF-16 surrogates",
            ))
        } else {
            Cow::Borrowed(text)
        }
    }

    #[inline]
    fn from_engine(&self, text: &str) -> String {
        if self.is_unicode && !text.is_ascii() {
            purust_core::purust_string_from_utf8(text)
        } else {
            text.to_owned()
        }
    }

    #[inline]
    fn from_engine_owned(&self, text: String) -> String {
        if self.is_unicode && !text.is_ascii() {
            purust_core::purust_string_from_utf8(&text)
        } else {
            text
        }
    }

    #[inline]
    fn captures<'s>(&self, text: &'s str, start: usize) -> Option<fancy_regex::Captures<'s>> {
        self.compiled
            .captures_from_pos(text, start)
            .unwrap_or_else(|error| panic!("Data.String.Regex: {error}"))
    }

    #[inline]
    fn find<'s>(&self, text: &'s str, start: usize) -> Option<fancy_regex::Match<'s>> {
        self.compiled
            .find_from_pos(text, start)
            .unwrap_or_else(|error| panic!("Data.String.Regex: {error}"))
    }
}

fn regex_unicode_text(text: &str) -> Result<String, String> {
    if text.is_ascii() {
        return Ok(text.to_owned());
    }
    char::decode_utf16(purust_core::purust_string_to_utf16(text))
        .map(|character| {
            character
                .map_err(|_| "Unicode mode does not support isolated UTF-16 surrogates".to_string())
        })
        .collect()
}

// Translate JS UTF-16 escapes to the engine's character representation. A
// backslash escaped by another backslash remains literal pattern text.
fn regex_pattern(source: &str, unicode: bool) -> Result<String, String> {
    let source = if unicode {
        regex_unicode_text(source)?
    } else {
        source.to_owned()
    };
    let chars: Vec<char> = source.chars().collect();
    let mut result = String::with_capacity(source.len());
    let mut index = 0;
    while index < chars.len() {
        if chars[index] != '\\' || index + 1 == chars.len() {
            result.push(chars[index]);
            index += 1;
            continue;
        }
        if chars[index + 1] == 'u' && index + 5 < chars.len() {
            let digits: String = chars[index + 2..index + 6].iter().collect();
            if let Ok(unit) = u16::from_str_radix(&digits, 16) {
                index += 6;
                let character = if !unicode {
                    purust_core::purust_char_from_code_unit(unit)
                } else if (0xd800..=0xdbff).contains(&unit)
                    && index + 5 < chars.len()
                    && chars[index] == '\\'
                    && chars[index + 1] == 'u'
                {
                    let low: String = chars[index + 2..index + 6].iter().collect();
                    let low = u16::from_str_radix(&low, 16).map_err(|error| error.to_string())?;
                    if !(0xdc00..=0xdfff).contains(&low) {
                        return Err("Invalid Unicode surrogate pair".to_string());
                    }
                    index += 6;
                    char::from_u32(
                        0x10000 + (((unit as u32) - 0xd800) << 10) + (low as u32) - 0xdc00,
                    )
                    .unwrap()
                } else {
                    char::from_u32(unit as u32).ok_or_else(|| {
                        "Unicode mode does not support isolated UTF-16 surrogates".to_string()
                    })?
                };
                result.push_str(&format!("\\x{{{:x}}}", character as u32));
                continue;
            }
        }
        result.push(chars[index]);
        result.push(chars[index + 1]);
        index += 2;
    }
    Ok(result)
}

#[inline]
fn regex_next_position(text: &str, position: usize) -> usize {
    position + text[position..].chars().next().map_or(1, char::len_utf8)
}

fn regex_each_match<'s>(
    regex: &Regex,
    text: &'s str,
    global: bool,
    mut visit: impl FnMut(fancy_regex::Captures<'s>),
) {
    let mut position = 0;
    while position <= text.len() {
        let Some(captures) = regex.captures(text, position) else {
            break;
        };
        let matched = captures
            .get(0)
            .expect("Regex captures include the full match");
        if regex.is_sticky && matched.start() != position {
            break;
        }
        let next = if matched.start() == matched.end() {
            regex_next_position(text, matched.end())
        } else {
            matched.end()
        };
        visit(captures);
        if !global {
            break;
        }
        position = next;
    }
}

fn regex_each_find<'s>(
    regex: &Regex,
    text: &'s str,
    global: bool,
    mut visit: impl FnMut(fancy_regex::Match<'s>),
) {
    let mut position = 0;
    while position <= text.len() {
        let Some(matched) = regex.find(text, position) else {
            break;
        };
        if regex.is_sticky && matched.start() != position {
            break;
        }
        let next = if matched.start() == matched.end() {
            regex_next_position(text, matched.end())
        } else {
            matched.end()
        };
        visit(matched);
        if !global {
            break;
        }
        position = next;
    }
}

fn regex_display_source(source: &str) -> String {
    if source.is_empty() {
        return "(?:)".to_string();
    }
    let mut result = String::with_capacity(source.len());
    let mut escaped = false;
    for character in source.chars() {
        match character {
            '/' if !escaped => result.push_str("\\/"),
            '\n' => result.push_str("\\n"),
            '\r' => result.push_str("\\r"),
            '\u{2028}' => result.push_str("\\u2028"),
            '\u{2029}' => result.push_str("\\u2029"),
            _ => result.push(character),
        }
        escaped = character == '\\' && !escaped;
    }
    result
}

pub fn Data_String_Regex_regexImpl(
    left: purust_core::Func1<String, Rc<Purs_Data_Either::Either>>,
    right: purust_core::Func1<Rc<Regex>, Rc<Purs_Data_Either::Either>>,
    source: String,
    flags: String,
) -> Rc<Purs_Data_Either::Either> {
    let mut canonical_flags = String::new();
    for flag in flags.chars() {
        if !"gimsuy".contains(flag) || flags.matches(flag).count() != 1 {
            return left(format!("Invalid regular expression flag: {flag}"));
        }
    }
    for flag in "gimsuy".chars() {
        if flags.contains(flag) {
            canonical_flags.push(flag);
        }
    }
    let is_global = canonical_flags.contains('g');
    let is_sticky = canonical_flags.contains('y');
    let is_unicode = canonical_flags.contains('u');
    let engine_source = match regex_pattern(&source, is_unicode) {
        Ok(pattern) => pattern,
        Err(error) => return left(purust_core::purust_string_from_utf8(&error)),
    };
    let modifiers: String = "ims".chars().filter(|flag| flags.contains(*flag)).collect();
    let pattern = if modifiers.is_empty() {
        engine_source
    } else {
        format!("(?{modifiers}){engine_source}")
    };
    match fancy_regex::Regex::new(&pattern) {
        Ok(compiled) => {
            let has_named_groups = compiled.capture_names().any(|name| name.is_some());
            let captures_len = compiled.captures_len();
            let fast = fancy_regex::Expr::parse_tree(&pattern).ok().and_then(|tree| {
                let mut cooked = String::new();
                tree.expr.to_str(&mut cooked, 0);
                regex_automata::meta::Regex::new(&cooked).ok()
            });
            right(Rc::new(Regex {
                compiled,
                fast,
                fast_caps: perceus_ptr::CellLock::new(None),
                source: regex_display_source(&source),
                flags: canonical_flags,
                is_global,
                is_sticky,
                is_unicode,
                has_named_groups,
                captures_len,
            }))
        }
        Err(error) => left(purust_core::purust_string_from_utf8(&error.to_string())),
    }
}

pub fn Data_String_Regex_showRegexImpl(regex: Rc<Regex>) -> String {
    format!("/{}/{}", regex.source, regex.flags)
}

pub fn Data_String_Regex_source(regex: Rc<Regex>) -> String {
    regex.source.clone()
}

pub fn Data_String_Regex_flagsImpl(regex: Rc<Regex>) -> crate::UnknownType {
    crate::Value::Record_dotAll_global_ignoreCase_multiline_sticky_unicode(
        perceus_ptr::PerceusPtr::new(
            crate::Record_dotAll_global_ignoreCase_multiline_sticky_unicode {
                dotAll: Some(crate::Value::Bool(regex.has('s'))),
                global: Some(crate::Value::Bool(regex.is_global)),
                ignoreCase: Some(crate::Value::Bool(regex.has('i'))),
                multiline: Some(crate::Value::Bool(regex.has('m'))),
                sticky: Some(crate::Value::Bool(regex.is_sticky)),
                unicode: Some(crate::Value::Bool(regex.is_unicode)),
            },
        ),
    )
}

pub fn Data_String_Regex_test_ref(regex: &Regex, text: &str) -> bool {
    let text = regex.to_engine(text);
    if let Some(ref fast) = regex.fast {
        return fast
            .find(text.as_ref())
            .is_some_and(|matched| !regex.is_sticky || matched.start() == 0);
    }
    regex
        .find(&text, 0)
        .is_some_and(|matched| !regex.is_sticky || matched.start() == 0)
}

#[inline]
pub fn Data_String_Regex_match_first_len(regex: &Regex, text: &str) -> Option<i64> {
    let text = regex.to_engine(text);
    let (start, end) = if let Some(ref fast) = regex.fast {
        let matched = fast.find(text.as_ref())?;
        (matched.start(), matched.end())
    } else {
        let matched = regex.find(&text, 0)?;
        (matched.start(), matched.end())
    };
    if regex.is_sticky && start != 0 {
        return None;
    }
    let s = &text[start..end];
    let units = if s.is_ascii() {
        s.len()
    } else if regex.is_unicode {
        s.encode_utf16().count()
    } else {
        s.chars().count()
    };
    Some(units as i64)
}

pub fn Data_String_Regex_test(regex: Rc<Regex>, text: String) -> bool {
    Data_String_Regex_test_ref(&regex, &text)
}

#[inline(always)]
fn regex_maybe_value(value: Rc<Purs_Data_Maybe::Maybe>) -> crate::UnknownType {
    crate::Value::ClassShared(value)
}

pub fn Data_String_Regex__match_ref(
    just: purust_core::Func1<crate::UnknownType, Rc<Purs_Data_Maybe::Maybe>>,
    nothing: Rc<Purs_Data_Maybe::Maybe>,
    regex: &Regex,
    text: &str,
) -> Rc<Purs_Data_Maybe::Maybe> {
    let text = regex.to_engine(text);
    let mut matches = Vec::new();
    if regex.is_global || regex.captures_len == 1 {
        regex_each_find(regex, &text, regex.is_global, |matched| {
            let value = just(crate::Value::String(regex.from_engine(matched.as_str())));
            matches.push(regex_maybe_value(value));
        });
    } else {
        regex_each_match(regex, &text, false, |captures| {
            matches.reserve(captures.len());
            for index in 0..captures.len() {
                let value = captures.get(index).map_or_else(
                    || nothing.clone(),
                    |matched| just(crate::Value::String(regex.from_engine(matched.as_str()))),
                );
                matches.push(regex_maybe_value(value));
            }
        });
    }
    if matches.is_empty() {
        nothing
    } else {
        just(crate::mk_array(matches))
    }
}

pub fn Data_String_Regex__match(
    just: purust_core::Func1<crate::UnknownType, Rc<Purs_Data_Maybe::Maybe>>,
    nothing: Rc<Purs_Data_Maybe::Maybe>,
    regex: Rc<Regex>,
    text: String,
) -> Rc<Purs_Data_Maybe::Maybe> {
    Data_String_Regex__match_ref(just, nothing, &regex, &text)
}

// JavaScript replacement tokens differ from fancy-regex's `$name` syntax.
fn regex_expand_replacement(
    replacement: &str,
    text: &str,
    captures: &fancy_regex::Captures<'_>,
    named_groups: bool,
    out: &mut String,
) {
    let matched = captures.get(0).unwrap();
    let bytes = replacement.as_bytes();
    let mut position = 0;
    while position < bytes.len() {
        if bytes[position] != b'$' || position + 1 == bytes.len() {
            let character = replacement[position..].chars().next().unwrap();
            out.push(character);
            position += character.len_utf8();
            continue;
        }
        match bytes[position + 1] {
            b'$' => out.push('$'),
            b'&' => out.push_str(matched.as_str()),
            b'`' => out.push_str(&text[..matched.start()]),
            b'\'' => out.push_str(&text[matched.end()..]),
            b'0'..=b'9' => {
                let mut group = (bytes[position + 1] - b'0') as usize;
                let mut digits = 1;
                if position + 2 < bytes.len() && bytes[position + 2].is_ascii_digit() {
                    let two_digits = group * 10 + (bytes[position + 2] - b'0') as usize;
                    if two_digits > 0 && two_digits < captures.len() {
                        group = two_digits;
                        digits = 2;
                    }
                }
                if group == 0 || group >= captures.len() {
                    out.push('$');
                    position += 1;
                    continue;
                }
                if let Some(group) = captures.get(group) {
                    out.push_str(group.as_str());
                }
                position += 1 + digits;
                continue;
            }
            b'<' if named_groups => {
                if let Some(end) = replacement[position + 2..].find('>') {
                    let end = position + 2 + end;
                    if let Some(group) = captures.name(&replacement[position + 2..end]) {
                        out.push_str(group.as_str());
                    }
                    position = end + 1;
                    continue;
                }
                out.push('$');
                position += 1;
                continue;
            }
            _ => {
                out.push('$');
                position += 1;
                continue;
            }
        }
        position += 2;
    }
}

pub fn Data_String_Regex_replace_ref(regex: &Regex, replacement: &str, text: &str) -> String {
    let text = regex.to_engine(text);
    let replacement = regex.to_engine(replacement);
    let mut result = String::with_capacity(text.len());
    let mut last_end = 0;
    if !replacement.as_bytes().contains(&b'$') {
        regex_each_find(regex, &text, regex.is_global, |matched| {
            result.push_str(&text[last_end..matched.start()]);
            result.push_str(&replacement);
            last_end = matched.end();
        });
    } else {
        let named_groups = regex.has_named_groups;
        regex_each_match(regex, &text, regex.is_global, |captures| {
            let matched = captures.get(0).unwrap();
            result.push_str(&text[last_end..matched.start()]);
            regex_expand_replacement(&replacement, &text, &captures, named_groups, &mut result);
            last_end = matched.end();
        });
    }
    result.push_str(&text[last_end..]);
    regex.from_engine_owned(result)
}

pub fn Data_String_Regex_replace(regex: Rc<Regex>, replacement: String, text: String) -> String {
    Data_String_Regex_replace_ref(&regex, &replacement, &text)
}

pub fn Data_String_Regex__replaceBy_ref(
    just: purust_core::Func1<crate::UnknownType, Rc<Purs_Data_Maybe::Maybe>>,
    nothing: Rc<Purs_Data_Maybe::Maybe>,
    regex: &Regex,
    replacement: purust_core::Func2<String, crate::UnknownType, String>,
    text: &str,
) -> String {
    let text = regex.to_engine(text);
    let mut result = String::with_capacity(text.len());
    let mut last_end = 0;
    if regex.captures_len == 1 {
        let empty_groups = crate::mk_array(Vec::new());
        regex_each_find(regex, &text, regex.is_global, |matched| {
            result.push_str(&text[last_end..matched.start()]);
            let rep = replacement(regex.from_engine(matched.as_str()), empty_groups.clone());
            result.push_str(&regex.to_engine(&rep));
            last_end = matched.end();
        });
    } else {
        regex_each_match(regex, &text, regex.is_global, |captures| {
            let matched = captures.get(0).unwrap();
            result.push_str(&text[last_end..matched.start()]);
            let mut groups = Vec::with_capacity(captures.len() - 1);
            for index in 1..captures.len() {
                groups.push(regex_maybe_value(captures.get(index).map_or_else(
                    || nothing.clone(),
                    |group| just(crate::Value::String(regex.from_engine(group.as_str()))),
                )));
            }
            let rep = replacement(regex.from_engine(matched.as_str()), crate::mk_array(groups));
            result.push_str(&regex.to_engine(&rep));
            last_end = matched.end();
        });
    }
    result.push_str(&text[last_end..]);
    regex.from_engine_owned(result)
}

pub fn Data_String_Regex__replaceBy(
    just: purust_core::Func1<crate::UnknownType, Rc<Purs_Data_Maybe::Maybe>>,
    nothing: Rc<Purs_Data_Maybe::Maybe>,
    regex: Rc<Regex>,
    replacement: purust_core::Func2<String, crate::UnknownType, String>,
    text: String,
) -> String {
    Data_String_Regex__replaceBy_ref(just, nothing, &regex, replacement, &text)
}

pub fn Data_String_Regex_replaceBy_slices_ref<F>(
    regex: &Regex,
    text: &str,
    mut write_rep: F,
) -> String
where
    F: FnMut(&str, &[Option<&str>], &mut String),
{
    let text = regex.to_engine(text);
    let mut result = String::with_capacity(text.len() + (text.len() >> 2));
    let mut last_end = 0usize;
    let n_groups = regex.captures_len.saturating_sub(1);
    let direct_out = !regex.is_unicode;
    let mut scratch = String::new();
    if let Some(ref fast) = regex.fast {
        let mut caps = regex
            .fast_caps
            .lock()
            .take()
            .unwrap_or_else(|| fast.create_captures());
        let mut group_stack: [Option<&str>; 16] = [None; 16];
        let mut group_heap: Vec<Option<&str>> = if n_groups > 16 { vec![None; n_groups] } else { Vec::new() };
        let mut position = 0usize;
        while position <= text.len() {
            let input = regex_automata::Input::new(text.as_ref()).span(position..text.len());
            fast.captures(input, &mut caps);
            let Some(matched) = caps.get_match() else {
                break;
            };
            if regex.is_sticky && matched.start() != position {
                break;
            }
            let next = if matched.start() == matched.end() {
                regex_next_position(&text, matched.end())
            } else {
                matched.end()
            };
            result.push_str(&text[last_end..matched.start()]);
            let m_slice = &text[matched.start()..matched.end()];
            if direct_out || text.is_ascii() {
                let groups_slice: &mut [Option<&str>] = if n_groups <= 16 {
                    &mut group_stack[..n_groups]
                } else {
                    &mut group_heap[..n_groups]
                };
                for (i, slot) in groups_slice.iter_mut().enumerate() {
                    *slot = caps.get_group(i + 1).map(|sp| &text[sp.start..sp.end]);
                }
                if direct_out {
                    write_rep(m_slice, groups_slice, &mut result);
                } else {
                    scratch.clear();
                    write_rep(m_slice, groups_slice, &mut scratch);
                    result.push_str(&regex.to_engine(&scratch));
                }
            } else {
                let m_owned = regex.from_engine(m_slice);
                let g_owned: Vec<Option<String>> = (1..=n_groups)
                    .map(|idx| caps.get_group(idx).map(|sp| regex.from_engine(&text[sp.start..sp.end])))
                    .collect();
                let g_refs: Vec<Option<&str>> = g_owned.iter().map(|o| o.as_deref()).collect();
                scratch.clear();
                write_rep(&m_owned, &g_refs, &mut scratch);
                result.push_str(&regex.to_engine(&scratch));
            }
            last_end = matched.end();
            if !regex.is_global {
                break;
            }
            position = next;
        }
        *regex.fast_caps.lock() = Some(caps);
    } else {
        let mut group_stack: [Option<&str>; 16] = [None; 16];
        let mut group_heap: Vec<Option<&str>> = if n_groups > 16 { vec![None; n_groups] } else { Vec::new() };
        regex_each_match(regex, &text, regex.is_global, |captures| {
            let matched = captures.get(0).unwrap();
            result.push_str(&text[last_end..matched.start()]);
            if direct_out || text.is_ascii() {
                let groups_slice: &mut [Option<&str>] = if n_groups <= 16 {
                    &mut group_stack[..n_groups]
                } else {
                    &mut group_heap[..n_groups]
                };
                for (i, slot) in groups_slice.iter_mut().enumerate() {
                    *slot = captures.get(i + 1).map(|g| g.as_str());
                }
                if direct_out {
                    write_rep(matched.as_str(), groups_slice, &mut result);
                } else {
                    scratch.clear();
                    write_rep(matched.as_str(), groups_slice, &mut scratch);
                    result.push_str(&regex.to_engine(&scratch));
                }
            } else {
                let m_owned = regex.from_engine(matched.as_str());
                let g_owned: Vec<Option<String>> = (1..=n_groups)
                    .map(|idx| captures.get(idx).map(|g| regex.from_engine(g.as_str())))
                    .collect();
                let g_refs: Vec<Option<&str>> = g_owned.iter().map(|o| o.as_deref()).collect();
                scratch.clear();
                write_rep(&m_owned, &g_refs, &mut scratch);
                result.push_str(&regex.to_engine(&scratch));
            }
            last_end = matched.end();
        });
    }
    result.push_str(&text[last_end..]);
    regex.from_engine_owned(result)
}

pub fn Data_String_Regex__search(
    just: purust_core::Func1<crate::UnknownType, Rc<Purs_Data_Maybe::Maybe>>,
    nothing: Rc<Purs_Data_Maybe::Maybe>,
    regex: Rc<Regex>,
    text: String,
) -> Rc<Purs_Data_Maybe::Maybe> {
    let text = regex.to_engine(&text);
    match regex.find(&text, 0) {
        Some(matched) => {
            let start = matched.start();
            if regex.is_sticky && start != 0 {
                return nothing;
            }
            let prefix = &text[..start];
            let units = if prefix.is_ascii() {
                prefix.len()
            } else if regex.is_unicode {
                prefix.encode_utf16().count()
            } else {
                prefix.as_bytes().iter().filter(|&&b| (b & 0xc0) != 0x80).count()
            };
            just(crate::Value::Int(units as i64))
        }
        None => nothing,
    }
}

pub fn Data_String_Regex_split(regex: Rc<Regex>, text: String) -> crate::UnknownType {
    let text = regex.to_engine(&text);
    if text.is_empty() {
        return crate::mk_array(if regex.find(&text, 0).is_some() {
            Vec::new()
        } else {
            vec![crate::Value::String(String::new())]
        });
    }
    let mut parts = Vec::new();
    let mut last_end = 0;
    let mut position = 0;
    // String.split scans all separators, independently of the regex's g/y flags.
    if regex.captures_len == 1 {
        while position < text.len() {
            let Some(matched) = regex.find(&text, position) else {
                break;
            };
            if matched.start() == matched.end()
                && (matched.end() == last_end || matched.end() == text.len())
            {
                position = regex_next_position(&text, matched.end());
                continue;
            }
            parts.push(crate::Value::String(
                regex.from_engine(&text[last_end..matched.start()]),
            ));
            last_end = matched.end();
            position = last_end;
        }
    } else {
        while position < text.len() {
            let Some(captures) = regex.captures(&text, position) else {
                break;
            };
            let matched = captures.get(0).unwrap();
            if matched.start() == matched.end()
                && (matched.end() == last_end || matched.end() == text.len())
            {
                position = regex_next_position(&text, matched.end());
                continue;
            }
            parts.push(crate::Value::String(
                regex.from_engine(&text[last_end..matched.start()]),
            ));
            for index in 1..captures.len() {
                // JS inserts undefined for unmatched split captures, represented by Unit.
                parts.push(captures.get(index).map_or(crate::Value::Unit, |group| {
                    crate::Value::String(regex.from_engine(group.as_str()))
                }));
            }
            last_end = matched.end();
            position = last_end;
        }
    }
    parts.push(crate::Value::String(regex.from_engine(&text[last_end..])));
    crate::mk_array(parts)
}
