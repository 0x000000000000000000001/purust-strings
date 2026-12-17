use std::borrow::Cow;
use std::rc::Rc;

/// Immutable compiled regex: calls never share JavaScript's mutable lastIndex.
/// Without `u`, the engine sees one scalar per encoded UTF-16 code unit.
/// Unicode mode decodes complete code points before matching. Isolated
/// surrogates in a `u` pattern return Left; isolated surrogates in `u` input or
/// replacements raise an explicit error. They are never replaced with U+FFFD.
/// Pattern syntax and character-class behavior otherwise follow fancy-regex.
const ASCII_DFA_DEAD: u8 = 0xFF;
const ASCII_DFA_MAX_STATES: usize = 64;

/// Compact anchored DFA over ASCII bytes (`0x00..=0x7F`) derived directly from
/// a `regex_automata::nfa::thompson::NFA` via leftmost-first subset construction.
/// Runs lock-free on ASCII prefixes and signals `Err(())` to fall back to the
/// full engine only when a byte `>= 0x80` reaches a state with non-ASCII NFA edges.
#[derive(Clone)]
struct AsciiDfa {
    trans: Vec<u8>,
    accept_mask: u64,
    non_ascii_mask: u64,
    end_accept_mask: u64,
    start: u8,
}

impl AsciiDfa {
    #[inline(always)]
    fn find_anchored(&self, bytes: &[u8]) -> Result<Option<usize>, ()> {
        let mut state = self.start;
        let mut last_match = if (self.accept_mask & (1u64 << state)) != 0 {
            Some(0)
        } else {
            None
        };
        let trans = self.trans.as_slice();
        let mut pos = 0;
        while pos < bytes.len() {
            let b = unsafe { *bytes.get_unchecked(pos) };
            if b >= 0x80 {
                if (self.non_ascii_mask & (1u64 << state)) != 0 {
                    return Err(());
                }
                return Ok(last_match);
            }
            let next = unsafe { *trans.get_unchecked((state as usize) * 128 + (b as usize)) };
            if next == ASCII_DFA_DEAD {
                return Ok(last_match);
            }
            state = next;
            pos += 1;
            if (self.accept_mask & (1u64 << state)) != 0 {
                last_match = Some(pos);
            }
        }
        if (self.end_accept_mask & (1u64 << state)) != 0 {
            last_match = Some(pos);
        }
        Ok(last_match)
    }
}

pub struct Regex {
    compiled: fancy_regex::Regex,
    fast: Option<regex_automata::meta::Regex>,
    ascii_dfa: Option<AsciiDfa>,
    dense_dfa: Option<regex_automata::dfa::dense::DFA<Vec<u32>>>,
    prefilter: Option<regex_automata::meta::Regex>,
    fast_caps: perceus_ptr::CellLock<Option<regex_automata::util::captures::Captures>>,
    first_bytes: [u64; 4],
    has_first_byte_filter: bool,
    ascii_only: bool,
    source: String,
    flags: String,
    is_global: bool,
    is_sticky: bool,
    is_unicode: bool,
    is_start_anchored: bool,
    has_named_groups: bool,
    captures_len: usize,
}

impl Clone for Regex {
    fn clone(&self) -> Self {
        Self {
            compiled: self.compiled.clone(),
            fast: self.fast.clone(),
            ascii_dfa: self.ascii_dfa.clone(),
            dense_dfa: self.dense_dfa.clone(),
            prefilter: self.prefilter.clone(),
            fast_caps: perceus_ptr::CellLock::new(None),
            first_bytes: self.first_bytes,
            has_first_byte_filter: self.has_first_byte_filter,
            ascii_only: self.ascii_only,
            source: self.source.clone(),
            flags: self.flags.clone(),
            is_global: self.is_global,
            is_sticky: self.is_sticky,
            is_unicode: self.is_unicode,
            is_start_anchored: self.is_start_anchored,
            has_named_groups: self.has_named_groups,
            captures_len: self.captures_len,
        }
    }
}

/// Returns true iff every scalar in `text` is `< 0xD800` (unshifted in purust's
/// internal UTF-16-code-unit encoding, hence already exact UTF-8 with no surrogates).
/// Shifted code units `0xD800..=0xFFFF` occupy `U+E000..=U+107FF`, whose UTF-8
/// lead bytes are always `>= 0xEE`, while no byte of `U+0000..=U+D7FF` reaches `0xEE`.
#[inline]
fn is_unshifted_utf8(text: &str) -> bool {
    let bytes = text.as_bytes();
    let mut chunks = bytes.chunks_exact(16);
    for chunk in &mut chunks {
        let mut high = false;
        for &b in chunk {
            high |= b >= 0xee;
        }
        if high {
            return false;
        }
    }
    chunks.remainder().iter().all(|&b| b < 0xee)
}

impl Regex {
    #[inline]
    fn has(&self, flag: char) -> bool {
        self.flags.contains(flag)
    }

    #[inline(always)]
    fn first_byte_rejects(&self, text: &str) -> bool {
        if !self.has_first_byte_filter {
            return false;
        }
        let bytes = text.as_bytes();
        if bytes.is_empty() {
            return true;
        }
        let b0 = bytes[0];
        // In Unicode mode, shifted BMP (>= U+E000) and surrogate pairs start with
        // lead bytes >= 0xEE in purust's internal encoding, so let to_engine decode them.
        if self.is_unicode && b0 >= 0xee {
            return false;
        }
        (self.first_bytes[(b0 >> 6) as usize] & (1u64 << (b0 & 63))) == 0
    }

    #[inline]
    fn to_engine<'s>(&self, text: &'s str) -> Cow<'s, str> {
        if self.is_unicode && !self.ascii_only && !is_unshifted_utf8(text) {
            Cow::Owned(regex_unicode_text(text).expect(
                "Data.String.Regex: Unicode mode does not support isolated UTF-16 surrogates",
            ))
        } else {
            Cow::Borrowed(text)
        }
    }

    #[inline]
    fn to_engine_purs<'s>(&self, text: &'s purust_core::PursString) -> Cow<'s, str> {
        if self.is_unicode && !self.ascii_only && !text.is_unshifted_utf8_fast() {
            Cow::Owned(regex_unicode_text(text.as_str()).expect(
                "Data.String.Regex: Unicode mode does not support isolated UTF-16 surrogates",
            ))
        } else {
            Cow::Borrowed(text.as_str())
        }
    }

    #[inline]
    fn from_engine_purs(&self, text: &str) -> purust_core::PursString {
        if self.is_unicode && !self.ascii_only && !is_unshifted_utf8(text) {
            purust_core::PursString::from_std_string(purust_core::purust_string_from_utf8(text))
        } else {
            purust_core::PursString::from_str_slice(text)
        }
    }

    #[inline]
    fn from_engine(&self, text: &str) -> String {
        if self.is_unicode && !self.ascii_only && !is_unshifted_utf8(text) {
            purust_core::purust_string_from_utf8(text)
        } else {
            text.to_owned()
        }
    }

    #[inline]
    fn from_engine_owned(&self, text: String) -> String {
        if self.is_unicode && !self.ascii_only && !is_unshifted_utf8(&text) {
            purust_core::purust_string_from_utf8(&text)
        } else {
            text
        }
    }

    #[inline]
    fn prefilter_rejects(&self, text: &str, start: usize) -> bool {
        if self.is_start_anchored && start > 0 {
            return true;
        }
        if let Some(ref prefilter) = self.prefilter {
            let anchored = if self.is_sticky || (self.is_start_anchored && start == 0) {
                regex_automata::Anchored::Yes
            } else {
                regex_automata::Anchored::No
            };
            let input = regex_automata::Input::new(text)
                .span(start..text.len())
                .anchored(anchored);
            if !prefilter.is_match(input) {
                return true;
            }
        }
        false
    }

    #[inline]
    fn captures<'s>(&self, text: &'s str, start: usize) -> Option<fancy_regex::Captures<'s>> {
        if self.prefilter_rejects(text, start) {
            return None;
        }
        self.compiled
            .captures_from_pos(text, start)
            .unwrap_or_else(|error| panic!("Data.String.Regex: {error}"))
    }

    #[inline]
    fn find<'s>(&self, text: &'s str, start: usize) -> Option<fancy_regex::Match<'s>> {
        if self.prefilter_rejects(text, start) {
            return None;
        }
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

fn regex_expr_is_start_anchored(expr: &fancy_regex::Expr) -> bool {
    use fancy_regex::{Assertion, Expr};
    match expr {
        Expr::Assertion(Assertion::StartText) => true,
        Expr::Group(child) | Expr::AtomicGroup(child) => regex_expr_is_start_anchored(child),
        Expr::Concat(children) => children.first().is_some_and(regex_expr_is_start_anchored),
        Expr::Alt(children) => {
            !children.is_empty() && children.iter().all(regex_expr_is_start_anchored)
        }
        _ => false,
    }
}

/// Sound regular over-approximation `L(expr) ⊆ L(overapprox(expr))` used as a
/// fast DFA prefilter before invoking `fancy_regex::vm::run`.
fn regex_overapprox_expr(expr: fancy_regex::Expr) -> fancy_regex::Expr {
    use fancy_regex::{Assertion, Expr};
    match expr {
        Expr::Empty | Expr::Any { .. } | Expr::Literal { .. } | Expr::Delegate { .. } => expr,
        Expr::Assertion(
            Assertion::StartText
            | Assertion::EndText
            | Assertion::StartLine { .. }
            | Assertion::EndLine { .. },
        ) => expr,
        Expr::Assertion(_)
        | Expr::LookAround(_, _)
        | Expr::KeepOut
        | Expr::ContinueFromPreviousMatchEnd
        | Expr::BackrefExistsCondition(_) => Expr::Empty,
        Expr::Backref(_) => Expr::Repeat {
            child: Box::new(Expr::Any { newline: true }),
            lo: 0,
            hi: usize::MAX,
            greedy: true,
        },
        Expr::Concat(children) => {
            let mut approx: Vec<Expr> = children
                .into_iter()
                .map(regex_overapprox_expr)
                .filter(|child| !matches!(child, Expr::Empty))
                .collect();
            match approx.len() {
                0 => Expr::Empty,
                1 => approx.pop().unwrap(),
                _ => Expr::Concat(approx),
            }
        }
        Expr::Alt(children) => Expr::Alt(children.into_iter().map(regex_overapprox_expr).collect()),
        Expr::Group(child) | Expr::AtomicGroup(child) => regex_overapprox_expr(*child),
        Expr::Repeat {
            child,
            lo,
            hi,
            greedy,
        } => {
            let approx_child = regex_overapprox_expr(*child);
            if matches!(approx_child, Expr::Empty) {
                Expr::Empty
            } else {
                Expr::Repeat {
                    child: Box::new(Expr::Group(Box::new(approx_child))),
                    lo,
                    hi,
                    greedy,
                }
            }
        }
        Expr::Conditional {
            true_branch,
            false_branch,
            ..
        } => Expr::Alt(vec![
            regex_overapprox_expr(*true_branch),
            regex_overapprox_expr(*false_branch),
        ]),
        _ => Expr::Repeat {
            child: Box::new(Expr::Any { newline: true }),
            lo: 0,
            hi: usize::MAX,
            greedy: true,
        },
    }
}

fn regex_expr_is_easy(expr: &fancy_regex::Expr) -> bool {
    use fancy_regex::{Assertion, Expr};
    match expr {
        Expr::Empty | Expr::Any { .. } | Expr::Literal { .. } | Expr::Delegate { .. } => true,
        Expr::Assertion(
            Assertion::StartText
            | Assertion::EndText
            | Assertion::StartLine { .. }
            | Assertion::EndLine { .. },
        ) => true,
        Expr::Concat(children) | Expr::Alt(children) => children.iter().all(regex_expr_is_easy),
        Expr::Group(child) | Expr::Repeat { child, .. } => regex_expr_is_easy(child),
        _ => false,
    }
}

fn escape_char_for_class(c: char) -> String {
    match c {
        '\\' | '[' | ']' | '-' | '^' | '&' | '~' => format!("\\{c}"),
        _ => c.to_string(),
    }
}

fn is_single_char_class_syntax(s: &str) -> bool {
    if matches!(s, "\\d" | "\\D" | "\\w" | "\\W" | "\\s" | "\\S") {
        return true;
    }
    if (s.starts_with("\\p{") || s.starts_with("\\P{")) && s.ends_with('}') && s.len() > 4 {
        let body = &s[3..s.len() - 1];
        return body
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'=' | b':'));
    }
    if s.starts_with('[') && s.ends_with(']') && s.len() >= 3 {
        let chars: Vec<char> = s.chars().collect();
        let mut depth: usize = 0;
        let mut i = 0;
        while i < chars.len() {
            let c = chars[i];
            if c == '\\' {
                i += 2;
                continue;
            }
            if c == '[' {
                depth += 1;
                i += 1;
                if i < chars.len() && chars[i] == '^' {
                    i += 1;
                }
                if i < chars.len() && chars[i] == ']' {
                    i += 1;
                }
                continue;
            }
            if c == ']' {
                if depth == 0 {
                    return false;
                }
                depth -= 1;
                if depth == 0 {
                    return i + 1 == chars.len();
                }
            }
            i += 1;
        }
        return false;
    }
    false
}

fn regex_expr_single_char_class(expr: &fancy_regex::Expr) -> Option<String> {
    use fancy_regex::Expr;
    match expr {
        Expr::Delegate {
            inner,
            size: 1,
            casei: false,
        } if is_single_char_class_syntax(inner) => Some(inner.clone()),
        Expr::Literal { val, casei: false } => {
            let mut chars = val.chars();
            let c = chars.next()?;
            if chars.next().is_none() {
                Some(escape_char_for_class(c))
            } else {
                None
            }
        }
        Expr::Any { newline: true } => Some("[\\s\\S]".to_string()),
        Expr::Any { newline: false } => Some("[^\\n]".to_string()),
        _ => None,
    }
}

/// Exact algebraic desugaring of single-character lookaheads into regex-syntax
/// character-class set operations: `(?!A)B` -> `[[B]--[A]]` and `(?=A)B` -> `[[B]&&[A]]`
/// when both `A` and `B` are exact 1-char classes with no capture groups.
fn regex_desugar_char_lookahead(expr: fancy_regex::Expr) -> fancy_regex::Expr {
    use fancy_regex::{Expr, LookAround};
    match expr {
        Expr::Concat(children) => {
            let rewritten: Vec<Expr> = children.into_iter().map(regex_desugar_char_lookahead).collect();
            let mut out: Vec<Expr> = Vec::with_capacity(rewritten.len());
            for child in rewritten.into_iter().rev() {
                let merged = if let (
                    Expr::LookAround(inner, kind @ (LookAround::LookAhead | LookAround::LookAheadNeg)),
                    Some(next),
                ) = (&child, out.last())
                {
                    if let (Some(a), Some(b)) = (
                        regex_expr_single_char_class(inner),
                        regex_expr_single_char_class(next),
                    ) {
                        let wrap = |c: &str| {
                            if c.starts_with('[') {
                                c.to_string()
                            } else {
                                format!("[{c}]")
                            }
                        };
                        let op = if *kind == LookAround::LookAheadNeg {
                            "--"
                        } else {
                            "&&"
                        };
                        Some(Expr::Delegate {
                            inner: format!("[{}{}{}]", wrap(&b), op, wrap(&a)),
                            size: 1,
                            casei: false,
                        })
                    } else {
                        None
                    }
                } else {
                    None
                };
                if let Some(combined) = merged {
                    out.pop();
                    out.push(combined);
                } else {
                    out.push(child);
                }
            }
            out.reverse();
            if out.len() == 1 {
                out.pop().unwrap()
            } else {
                Expr::Concat(out)
            }
        }
        Expr::Alt(children) => {
            Expr::Alt(children.into_iter().map(regex_desugar_char_lookahead).collect())
        }
        Expr::Group(child) => Expr::Group(Box::new(regex_desugar_char_lookahead(*child))),
        Expr::Repeat {
            child,
            lo,
            hi,
            greedy,
        } => Expr::Repeat {
            child: Box::new(regex_desugar_char_lookahead(*child)),
            lo,
            hi,
            greedy,
        },
        Expr::LookAround(child, kind) => {
            Expr::LookAround(Box::new(regex_desugar_char_lookahead(*child)), kind)
        }
        other => other,
    }
}

fn regex_build_ascii_dfa(nfa: &regex_automata::nfa::thompson::NFA) -> Option<AsciiDfa> {
    use regex_automata::nfa::thompson::State;
    use regex_automata::util::look::Look;
    use regex_automata::util::primitives::StateID;
    use std::collections::HashMap;

    let n_states = nfa.states().len();
    for state in nfa.states() {
        if let State::Look { look, .. } = state {
            if !matches!(look, Look::Start | Look::End) {
                return None;
            }
        }
    }

    let epsilon_closure = |seeds: &[StateID], at_start: bool, at_end: bool| -> (Vec<StateID>, bool) {
        let mut seen = vec![false; n_states];
        let mut stack: Vec<StateID> = Vec::with_capacity(seeds.len() * 2);
        for &sid in seeds.iter().rev() {
            stack.push(sid);
        }
        let mut active: Vec<StateID> = Vec::new();
        let mut is_match = false;
        while let Some(sid) = stack.pop() {
            let idx = sid.as_usize();
            if idx >= n_states || seen[idx] {
                continue;
            }
            seen[idx] = true;
            match nfa.state(sid) {
                State::Match { .. } => {
                    is_match = true;
                    break;
                }
                State::Fail => {}
                State::Capture { next, .. } => stack.push(*next),
                State::Look { look: Look::Start, next } => {
                    if at_start {
                        stack.push(*next);
                    }
                }
                State::Look { look: Look::End, next } => {
                    if at_end {
                        stack.push(*next);
                    } else {
                        active.push(sid);
                    }
                }
                State::Look { .. } => {}
                State::Union { alternates } => {
                    for &alt in alternates.iter().rev() {
                        stack.push(alt);
                    }
                }
                State::BinaryUnion { alt1, alt2 } => {
                    stack.push(*alt2);
                    stack.push(*alt1);
                }
                State::ByteRange { .. } | State::Sparse(_) | State::Dense(_) => {
                    active.push(sid);
                }
            }
        }
        (active, is_match)
    };

    let start_key = epsilon_closure(&[nfa.start_anchored()], true, false);
    let mut state_map: HashMap<(Vec<StateID>, bool), u8> = HashMap::new();
    let mut state_keys: Vec<(Vec<StateID>, bool)> = Vec::new();
    state_map.insert(start_key.clone(), 0);
    state_keys.push(start_key);

    let mut trans: Vec<u8> = Vec::new();
    let mut accept_mask: u64 = 0;
    let mut non_ascii_mask: u64 = 0;
    let mut end_accept_mask: u64 = 0;

    let mut cursor = 0;
    while cursor < state_keys.len() {
        let (active, is_match) = state_keys[cursor].clone();
        if is_match {
            accept_mask |= 1u64 << cursor;
        }
        let mut has_non_ascii = false;
        let mut has_end_look = false;
        for &sid in &active {
            match nfa.state(sid) {
                State::ByteRange { trans: t } => {
                    if t.end >= 0x80 {
                        has_non_ascii = true;
                    }
                }
                State::Sparse(sparse) => {
                    if sparse.transitions.iter().any(|t| t.end >= 0x80) {
                        has_non_ascii = true;
                    }
                }
                State::Dense(dense) => {
                    if dense.transitions[0x80..].iter().any(|&next| next != StateID::ZERO) {
                        has_non_ascii = true;
                    }
                }
                State::Look { look: Look::End, .. } => {
                    has_end_look = true;
                }
                _ => {}
            }
        }
        if has_non_ascii {
            non_ascii_mask |= 1u64 << cursor;
        }
        if has_end_look {
            let (_, end_match) = epsilon_closure(&active, false, true);
            if end_match {
                end_accept_mask |= 1u64 << cursor;
            }
        }

        let row_start = trans.len();
        trans.resize(row_start + 128, ASCII_DFA_DEAD);
        let mut next_seeds: Vec<StateID> = Vec::new();
        for b in 0u8..128u8 {
            next_seeds.clear();
            for &sid in &active {
                match nfa.state(sid) {
                    State::ByteRange { trans: t } => {
                        if b >= t.start && b <= t.end {
                            next_seeds.push(t.next);
                        }
                    }
                    State::Sparse(sparse) => {
                        for t in sparse.transitions.iter() {
                            if b >= t.start && b <= t.end {
                                next_seeds.push(t.next);
                                break;
                            }
                        }
                    }
                    State::Dense(dense) => {
                        let next = dense.transitions[b as usize];
                        if next != StateID::ZERO {
                            next_seeds.push(next);
                        }
                    }
                    _ => {}
                }
            }
            if next_seeds.is_empty() {
                continue;
            }
            let next_key = epsilon_closure(&next_seeds, false, false);
            if next_key.0.is_empty() && !next_key.1 {
                continue;
            }
            let next_id = if let Some(&existing) = state_map.get(&next_key) {
                existing
            } else {
                if state_keys.len() >= ASCII_DFA_MAX_STATES {
                    return None;
                }
                let id = state_keys.len() as u8;
                state_map.insert(next_key.clone(), id);
                state_keys.push(next_key);
                id
            };
            trans[row_start + (b as usize)] = next_id;
        }
        cursor += 1;
    }

    Some(AsciiDfa {
        trans,
        accept_mask,
        non_ascii_mask,
        end_accept_mask,
        start: 0,
    })
}

/// Sound NFA analysis of an anchored regular expression (or its regular
/// over-approximation). Computes:
/// - `first_bytes`: 256-bit superset of bytes that can begin a match at offset 0.
/// - `can_match_empty`: whether a Match state is reachable from `start_anchored`
///   without consuming any input byte (conservatively following all Look assertions).
/// - `ascii_only`: whether every byte transition in the entire NFA is strictly `< 0x80`
///   and no Unicode word-boundary lookaround is used.
/// - `ascii_dfa`: optional compact anchored ASCII DFA when `build_ascii_dfa` is true.
fn regex_analyze_nfa(cooked: &str, build_ascii_dfa: bool) -> Option<([u64; 4], bool, bool, Option<AsciiDfa>)> {
    use regex_automata::nfa::thompson::{State, NFA};
    use regex_automata::util::look::Look;
    use regex_automata::util::primitives::StateID;

    let nfa = NFA::new(cooked).ok()?;
    let n_states = nfa.states().len();
    let mut visited = vec![false; n_states];
    let mut stack = vec![nfa.start_anchored()];
    let mut first_bytes = [0u64; 4];
    let mut can_match_empty = false;

    let mark_range = |bits: &mut [u64; 4], start: u8, end: u8| {
        for b in start..=end {
            bits[(b >> 6) as usize] |= 1u64 << (b & 63);
        }
    };

    while let Some(sid) = stack.pop() {
        let idx = sid.as_usize();
        if idx >= n_states || visited[idx] {
            continue;
        }
        visited[idx] = true;
        match nfa.state(sid) {
            State::ByteRange { trans } => mark_range(&mut first_bytes, trans.start, trans.end),
            State::Sparse(sparse) => {
                for trans in sparse.transitions.iter() {
                    mark_range(&mut first_bytes, trans.start, trans.end);
                }
            }
            State::Dense(dense) => {
                for (b, &next) in dense.transitions.iter().enumerate() {
                    if next != StateID::ZERO {
                        first_bytes[b >> 6] |= 1u64 << (b & 63);
                    }
                }
            }
            State::Look { next, .. } | State::Capture { next, .. } => stack.push(*next),
            State::Union { alternates } => {
                for &alt in alternates.iter() {
                    stack.push(alt);
                }
            }
            State::BinaryUnion { alt1, alt2 } => {
                stack.push(*alt1);
                stack.push(*alt2);
            }
            State::Match { .. } => can_match_empty = true,
            State::Fail => {}
        }
    }

    let mut ascii_only = true;
    for state in nfa.states() {
        match state {
            State::ByteRange { trans } => {
                if trans.end >= 0x80 {
                    ascii_only = false;
                    break;
                }
            }
            State::Sparse(sparse) => {
                if sparse.transitions.iter().any(|t| t.end >= 0x80) {
                    ascii_only = false;
                    break;
                }
            }
            State::Dense(dense) => {
                if dense.transitions[0x80..].iter().any(|&next| next != StateID::ZERO) {
                    ascii_only = false;
                    break;
                }
            }
            State::Look { look, .. } => {
                if !matches!(
                    look,
                    Look::Start
                        | Look::End
                        | Look::StartLF
                        | Look::EndLF
                        | Look::StartCRLF
                        | Look::EndCRLF
                        | Look::WordAscii
                        | Look::WordAsciiNegate
                        | Look::WordStartAscii
                        | Look::WordEndAscii
                        | Look::WordStartHalfAscii
                        | Look::WordEndHalfAscii
                ) {
                    ascii_only = false;
                    break;
                }
            }
            _ => {}
        }
    }

    let ascii_dfa = if build_ascii_dfa {
        regex_build_ascii_dfa(&nfa)
    } else {
        None
    };

    Some((first_bytes, can_match_empty, ascii_only, ascii_dfa))
}

const REGEX_CACHE_LIMIT: usize = 256;

struct RegexCache {
    by_source: std::collections::HashMap<String, Vec<(String, Rc<Regex>)>>,
    entries: usize,
}

impl RegexCache {
    fn new() -> Self {
        Self {
            by_source: std::collections::HashMap::new(),
            entries: 0,
        }
    }

    #[inline]
    fn get(&self, source: &str, flags: &str) -> Option<Rc<Regex>> {
        let bucket = self.by_source.get(source)?;
        for (cached_flags, compiled) in bucket {
            if cached_flags == flags {
                return Some(compiled.clone());
            }
        }
        None
    }

    fn insert(&mut self, source: &str, flags: &str, compiled: Rc<Regex>) {
        if self.entries >= REGEX_CACHE_LIMIT {
            self.by_source.clear();
            self.entries = 0;
        }
        let bucket = self.by_source.entry(source.to_owned()).or_default();
        for (cached_flags, slot) in bucket.iter_mut() {
            if cached_flags == flags {
                *slot = compiled;
                return;
            }
        }
        bucket.push((flags.to_owned(), compiled));
        self.entries += 1;
    }
}

thread_local! {
    static REGEX_CACHE: std::cell::RefCell<RegexCache> = std::cell::RefCell::new(RegexCache::new());
}

pub fn Data_String_Regex_regexImpl(
    left: purust_core::Func1<purust_core::PursString, Rc<Purs_Data_Either::Either>>,
    right: purust_core::Func1<Rc<Regex>, Rc<Purs_Data_Either::Either>>,
    source: purust_core::PursString,
    flags: purust_core::PursString,
) -> Rc<Purs_Data_Either::Either> {
    let source_str = source.as_str();
    let flags_str = flags.as_str();
    let cached = REGEX_CACHE.with(|cache| cache.borrow().get(source_str, flags_str));
    if let Some(regex) = cached {
        return right(regex);
    }
    let mut canonical_flags = String::new();
    for flag in flags_str.chars() {
        if !"gimsuy".contains(flag) || flags_str.matches(flag).count() != 1 {
            return left(purust_core::PursString::from_std_string(format!(
                "Invalid regular expression flag: {flag}"
            )));
        }
    }
    for flag in "gimsuy".chars() {
        if flags_str.contains(flag) {
            canonical_flags.push(flag);
        }
    }
    let is_global = canonical_flags.contains('g');
    let is_sticky = canonical_flags.contains('y');
    let is_unicode = canonical_flags.contains('u');
    let engine_source = match regex_pattern(source_str, is_unicode) {
        Ok(pattern) => pattern,
        Err(error) => {
            return left(purust_core::PursString::from_std_string(
                purust_core::purust_string_from_utf8(&error),
            ))
        }
    };
    let modifiers: String = "ims"
        .chars()
        .filter(|flag| flags_str.contains(*flag))
        .collect();
    let pattern = if modifiers.is_empty() {
        engine_source
    } else {
        format!("(?{modifiers}){engine_source}")
    };
    match fancy_regex::Regex::new(&pattern) {
        Ok(compiled) => {
            let has_named_groups = compiled.capture_names().any(|name| name.is_some());
            let captures_len = compiled.captures_len();
            let parsed_tree = fancy_regex::Expr::parse_tree(&pattern).ok();
            let is_start_anchored = !canonical_flags.contains('m')
                && parsed_tree
                    .as_ref()
                    .is_some_and(|tree| regex_expr_is_start_anchored(&tree.expr));
            let mut fast_cooked = None;
            let desugared_expr = parsed_tree.map(|tree| regex_desugar_char_lookahead(tree.expr));
            let fast = desugared_expr.as_ref().and_then(|expr| {
                if !regex_expr_is_easy(expr) {
                    return None;
                }
                let mut cooked = String::new();
                expr.to_str(&mut cooked, 0);
                let compiled_fast = regex_automata::meta::Regex::new(&cooked).ok()?;
                fast_cooked = Some(cooked);
                Some(compiled_fast)
            });
            let mut approx_cooked = None;
            let prefilter = if fast.is_some() {
                None
            } else {
                desugared_expr.and_then(|expr| {
                    let approx = regex_overapprox_expr(expr);
                    let mut cooked = String::new();
                    approx.to_str(&mut cooked, 0);
                    let compiled_pre = regex_automata::meta::Regex::new(&cooked).ok()?;
                    approx_cooked = Some(cooked);
                    Some(compiled_pre)
                })
            };
            let anchored_fast = (is_start_anchored || is_sticky) && fast.is_some();
            let nfa_info = if anchored_fast || (is_unicode && fast.is_some()) {
                fast_cooked
                    .as_deref()
                    .or(approx_cooked.as_deref())
                    .and_then(|cooked| regex_analyze_nfa(cooked, anchored_fast))
            } else {
                None
            };
            let (first_bytes, has_first_byte_filter, ascii_only, ascii_dfa) = match nfa_info {
                Some((bits, can_match_empty, nfa_ascii_only, dfa)) => (
                    bits,
                    (is_start_anchored || is_sticky) && !can_match_empty,
                    fast.is_some() && !can_match_empty && nfa_ascii_only,
                    dfa,
                ),
                None => ([u64::MAX; 4], false, false, None),
            };
            let dense_dfa = if anchored_fast && !(ascii_only && ascii_dfa.is_some()) {
                fast_cooked.as_deref().and_then(|cooked| {
                    use regex_automata::dfa::dense;
                    dense::Builder::new()
                        .configure(
                            dense::Config::new()
                                .start_kind(regex_automata::dfa::StartKind::Anchored)
                                .dfa_size_limit(Some(64 * 1024))
                                .accelerate(true),
                        )
                        .build(cooked)
                        .ok()
                })
            } else {
                None
            };
            let built = Rc::new(Regex {
                compiled,
                fast,
                ascii_dfa,
                dense_dfa,
                prefilter,
                fast_caps: perceus_ptr::CellLock::new(None),
                first_bytes,
                has_first_byte_filter,
                ascii_only,
                source: regex_display_source(source_str),
                flags: canonical_flags,
                is_global,
                is_sticky,
                is_unicode,
                is_start_anchored,
                has_named_groups,
                captures_len,
            });
            REGEX_CACHE.with(|cache| {
                cache.borrow_mut().insert(source_str, flags_str, built.clone());
            });
            right(built)
        }
        Err(error) => left(purust_core::PursString::from_std_string(
            purust_core::purust_string_from_utf8(&error.to_string()),
        )),
    }
}

pub fn Data_String_Regex_showRegexImpl(regex: Rc<Regex>) -> String {
    format!("/{}/{}", regex.source, regex.flags)
}

pub fn Data_String_Regex_source(regex: Rc<Regex>) -> String {
    regex.source.clone()
}

pub fn Data_String_Regex_flagsImpl(regex: Rc<Regex>) -> crate::UnknownType {
    crate::Record_dotAll_global_ignoreCase_multiline_sticky_unicode::into_value(
        crate::Record_dotAll_global_ignoreCase_multiline_sticky_unicode {
            dotAll: Some(crate::Value::Bool(regex.has('s'))),
            global: Some(crate::Value::Bool(regex.is_global)),
            ignoreCase: Some(crate::Value::Bool(regex.has('i'))),
            multiline: Some(crate::Value::Bool(regex.has('m'))),
            sticky: Some(crate::Value::Bool(regex.is_sticky)),
            unicode: Some(crate::Value::Bool(regex.is_unicode)),
        },
    )
}

pub fn Data_String_Regex_test_ref(regex: &Regex, text: &str) -> bool {
    if regex.first_byte_rejects(text) {
        return false;
    }
    let text = regex.to_engine(text);
    if let Some(ref dfa) = regex.ascii_dfa {
        if let Ok(opt) = dfa.find_anchored(text.as_bytes()) {
            return opt.is_some();
        }
    }
    if let Some(ref dfa) = regex.dense_dfa {
        use regex_automata::dfa::Automaton;
        let input = regex_automata::Input::new(text.as_ref())
            .anchored(regex_automata::Anchored::Yes);
        if let Ok(opt) = dfa.try_search_fwd(&input) {
            return opt.is_some();
        }
    }
    if let Some(ref fast) = regex.fast {
        let anchored = if regex.is_sticky || regex.is_start_anchored {
            regex_automata::Anchored::Yes
        } else {
            regex_automata::Anchored::No
        };
        return fast
            .find(regex_automata::Input::new(text.as_ref()).anchored(anchored))
            .is_some_and(|matched| !regex.is_sticky || matched.start() == 0);
    }
    regex
        .find(&text, 0)
        .is_some_and(|matched| !regex.is_sticky || matched.start() == 0)
}

#[inline]
pub fn Data_String_Regex_match_first_len(regex: &Regex, text: &str) -> Option<i64> {
    if regex.first_byte_rejects(text) {
        return None;
    }
    let text = regex.to_engine(text);
    if let Some(ref dfa) = regex.ascii_dfa {
        match dfa.find_anchored(text.as_bytes()) {
            Ok(Some(end)) => return Some(end as i64),
            Ok(None) => return None,
            Err(()) => {}
        }
    }
    let (start, end) = if let Some(ref dfa) = regex.dense_dfa {
        use regex_automata::dfa::Automaton;
        let input = regex_automata::Input::new(text.as_ref())
            .anchored(regex_automata::Anchored::Yes);
        match dfa.try_search_fwd(&input) {
            Ok(Some(hm)) => (0, hm.offset()),
            Ok(None) => return None,
            Err(_) => {
                let fast = regex.fast.as_ref()?;
                let matched = fast.find(input)?;
                (matched.start(), matched.end())
            }
        }
    } else if let Some(ref fast) = regex.fast {
        let anchored = if regex.is_sticky || regex.is_start_anchored {
            regex_automata::Anchored::Yes
        } else {
            regex_automata::Anchored::No
        };
        let matched = fast.find(regex_automata::Input::new(text.as_ref()).anchored(anchored))?;
        (matched.start(), matched.end())
    } else {
        let matched = regex.find(&text, 0)?;
        (matched.start(), matched.end())
    };
    if regex.is_sticky && start != 0 {
        return None;
    }
    let s = &text[start..end];
    let units = if regex.ascii_only || s.is_ascii() {
        s.len()
    } else if regex.is_unicode {
        s.encode_utf16().count()
    } else {
        s.chars().count()
    };
    Some(units as i64)
}

#[inline]
pub fn Data_String_Regex_test_purs(regex: &Regex, text: &purust_core::PursString) -> bool {
    let raw = text.as_str();
    if regex.first_byte_rejects(raw) {
        return false;
    }
    let text = regex.to_engine_purs(text);
    if let Some(ref dfa) = regex.ascii_dfa {
        if let Ok(opt) = dfa.find_anchored(text.as_bytes()) {
            return opt.is_some();
        }
    }
    if let Some(ref dfa) = regex.dense_dfa {
        use regex_automata::dfa::Automaton;
        let input = regex_automata::Input::new(text.as_ref())
            .anchored(regex_automata::Anchored::Yes);
        if let Ok(opt) = dfa.try_search_fwd(&input) {
            return opt.is_some();
        }
    }
    if let Some(ref fast) = regex.fast {
        let anchored = if regex.is_sticky || regex.is_start_anchored {
            regex_automata::Anchored::Yes
        } else {
            regex_automata::Anchored::No
        };
        return fast
            .find(regex_automata::Input::new(text.as_ref()).anchored(anchored))
            .is_some_and(|matched| !regex.is_sticky || matched.start() == 0);
    }
    regex
        .find(&text, 0)
        .is_some_and(|matched| !regex.is_sticky || matched.start() == 0)
}

#[inline]
pub fn Data_String_Regex_match_first_len_purs(
    regex: &Regex,
    text: &purust_core::PursString,
) -> Option<i64> {
    let raw = text.as_str();
    if regex.first_byte_rejects(raw) {
        return None;
    }
    let text = regex.to_engine_purs(text);
    if let Some(ref dfa) = regex.ascii_dfa {
        match dfa.find_anchored(text.as_bytes()) {
            Ok(Some(end)) => return Some(end as i64),
            Ok(None) => return None,
            Err(()) => {}
        }
    }
    let (start, end) = if let Some(ref dfa) = regex.dense_dfa {
        use regex_automata::dfa::Automaton;
        let input = regex_automata::Input::new(text.as_ref())
            .anchored(regex_automata::Anchored::Yes);
        match dfa.try_search_fwd(&input) {
            Ok(Some(hm)) => (0, hm.offset()),
            Ok(None) => return None,
            Err(_) => {
                let fast = regex.fast.as_ref()?;
                let matched = fast.find(input)?;
                (matched.start(), matched.end())
            }
        }
    } else if let Some(ref fast) = regex.fast {
        let anchored = if regex.is_sticky || regex.is_start_anchored {
            regex_automata::Anchored::Yes
        } else {
            regex_automata::Anchored::No
        };
        let matched = fast.find(regex_automata::Input::new(text.as_ref()).anchored(anchored))?;
        (matched.start(), matched.end())
    } else {
        let matched = regex.find(&text, 0)?;
        (matched.start(), matched.end())
    };
    if regex.is_sticky && start != 0 {
        return None;
    }
    let s = &text[start..end];
    let units = if regex.ascii_only || s.is_ascii() {
        s.len()
    } else if regex.is_unicode {
        s.encode_utf16().count()
    } else {
        s.chars().count()
    };
    Some(units as i64)
}

#[inline]
pub fn Data_String_Regex_match_first_str_purs(
    regex: &Regex,
    text: &purust_core::PursString,
) -> Option<purust_core::PursString> {
    let raw = text.as_str();
    if regex.first_byte_rejects(raw) {
        return None;
    }
    let engine = regex.to_engine_purs(text);
    let direct_slice = matches!(engine, Cow::Borrowed(_));
    if let Some(ref dfa) = regex.ascii_dfa {
        match dfa.find_anchored(engine.as_bytes()) {
            Ok(Some(end)) => {
                if direct_slice {
                    return Some(text.slice_bytes(0, end));
                }
                return Some(purust_core::PursString::from_str_slice(&engine[..end]));
            }
            Ok(None) => return None,
            Err(()) => {}
        }
    }
    let (start, end) = if let Some(ref dfa) = regex.dense_dfa {
        use regex_automata::dfa::Automaton;
        let input = regex_automata::Input::new(engine.as_ref())
            .anchored(regex_automata::Anchored::Yes);
        match dfa.try_search_fwd(&input) {
            Ok(Some(hm)) => (0, hm.offset()),
            Ok(None) => return None,
            Err(_) => {
                let fast = regex.fast.as_ref()?;
                let matched = fast.find(input)?;
                (matched.start(), matched.end())
            }
        }
    } else if let Some(ref fast) = regex.fast {
        let anchored = if regex.is_sticky || regex.is_start_anchored {
            regex_automata::Anchored::Yes
        } else {
            regex_automata::Anchored::No
        };
        let matched = fast.find(regex_automata::Input::new(engine.as_ref()).anchored(anchored))?;
        (matched.start(), matched.end())
    } else {
        let matched = regex.find(&engine, 0)?;
        (matched.start(), matched.end())
    };
    if regex.is_sticky && start != 0 {
        return None;
    }
    if direct_slice && (regex.ascii_only || text.is_unshifted_utf8_fast()) {
        return Some(text.slice_bytes(start, end));
    }
    Some(regex.from_engine_purs(&engine[start..end]))
}

#[inline]
pub fn Data_String_Regex_match_first_str_ref(
    regex: &Regex,
    text: &str,
) -> Option<purust_core::PursString> {
    if regex.first_byte_rejects(text) {
        return None;
    }
    let text = regex.to_engine(text);
    if let Some(ref dfa) = regex.ascii_dfa {
        match dfa.find_anchored(text.as_bytes()) {
            Ok(Some(end)) => return Some(purust_core::PursString::from_str_slice(&text[..end])),
            Ok(None) => return None,
            Err(()) => {}
        }
    }
    if let Some(ref dfa) = regex.dense_dfa {
        use regex_automata::dfa::Automaton;
        let input = regex_automata::Input::new(text.as_ref())
            .anchored(regex_automata::Anchored::Yes);
        match dfa.try_search_fwd(&input) {
            Ok(Some(hm)) => return Some(regex.from_engine_purs(&text[..hm.offset()])),
            Ok(None) => return None,
            Err(_) => {}
        }
    }
    if let Some(ref fast) = regex.fast {
        let anchored = if regex.is_sticky || regex.is_start_anchored {
            regex_automata::Anchored::Yes
        } else {
            regex_automata::Anchored::No
        };
        let matched = fast.find(regex_automata::Input::new(text.as_ref()).anchored(anchored))?;
        if regex.is_sticky && matched.start() != 0 {
            return None;
        }
        return Some(regex.from_engine_purs(&text[matched.start()..matched.end()]));
    }
    let matched = regex.find(&text, 0)?;
    if regex.is_sticky && matched.start() != 0 {
        return None;
    }
    Some(regex.from_engine_purs(matched.as_str()))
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
    if regex.first_byte_rejects(text) {
        return nothing;
    }
    let text = regex.to_engine(text);
    if let Some(ref fast) = regex.fast {
        if !regex.is_global {
            let anchored = if regex.is_sticky || regex.is_start_anchored {
                regex_automata::Anchored::Yes
            } else {
                regex_automata::Anchored::No
            };
            let input = regex_automata::Input::new(text.as_ref()).anchored(anchored);
            if regex.captures_len == 1 {
                let Some(matched) = fast.find(input) else {
                    return nothing;
                };
                if regex.is_sticky && matched.start() != 0 {
                    return nothing;
                }
                let value = just(crate::Value::String(
                    regex.from_engine(&text[matched.start()..matched.end()]),
                ));
                return just(crate::mk_array(vec![regex_maybe_value(value)]));
            }
            let mut caps = regex
                .fast_caps
                .lock()
                .take()
                .unwrap_or_else(|| fast.create_captures());
            fast.captures(input, &mut caps);
            let matched = caps.get_match();
            let result = match matched {
                Some(m) if !regex.is_sticky || m.start() == 0 => {
                    let mut matches = Vec::with_capacity(regex.captures_len);
                    for index in 0..regex.captures_len {
                        let value = caps.get_group(index).map_or_else(
                            || nothing.clone(),
                            |span| {
                                just(crate::Value::String(
                                    regex.from_engine(&text[span.start..span.end]),
                                ))
                            },
                        );
                        matches.push(regex_maybe_value(value));
                    }
                    Some(matches)
                }
                _ => None,
            };
            *regex.fast_caps.lock() = Some(caps);
            return match result {
                Some(matches) => just(crate::mk_array(matches)),
                None => nothing,
            };
        }
        let mut matches = Vec::new();
        let mut position = 0usize;
        while position <= text.len() {
            if regex.is_start_anchored && position > 0 {
                break;
            }
            let anchored = if regex.is_sticky || (regex.is_start_anchored && position == 0) {
                regex_automata::Anchored::Yes
            } else {
                regex_automata::Anchored::No
            };
            let input = regex_automata::Input::new(text.as_ref())
                .span(position..text.len())
                .anchored(anchored);
            let Some(matched) = fast.find(input) else {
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
            let value = just(crate::Value::String(
                regex.from_engine(&text[matched.start()..matched.end()]),
            ));
            matches.push(regex_maybe_value(value));
            position = next;
        }
        return if matches.is_empty() {
            nothing
        } else {
            just(crate::mk_array(matches))
        };
    }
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
    let direct_out = !regex.is_unicode || regex.ascii_only;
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
            } else if regex.is_unicode && !regex.ascii_only {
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
