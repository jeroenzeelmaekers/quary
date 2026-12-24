use super::delimiter::Delimiter;

pub(super) struct Scan {
    pub end: usize,
    pub closed: bool,
}

fn closed(end: usize) -> Scan {
    Scan { end, closed: true }
}

fn open(bytes: &[u8]) -> Scan {
    Scan {
        end: bytes.len(),
        closed: false,
    }
}

pub(super) fn is_space(byte: u8) -> bool {
    matches!(byte, b' ' | b'\t' | b'\n' | b'\r' | 0x0b | 0x0c)
}

pub(super) fn skip_space(bytes: &[u8], start: usize) -> usize {
    let mut at = start;
    while bytes.get(at).is_some_and(|&byte| is_space(byte)) {
        at += 1;
    }
    at
}

pub(super) fn starts_word(byte: u8) -> bool {
    byte.is_ascii_alphabetic() || byte == b'_' || byte >= 0x80
}

fn continues_word(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || byte == b'_' || byte == b'$' || byte >= 0x80
}

pub(super) fn word_end(bytes: &[u8], start: usize, delimiter: Option<&Delimiter>) -> usize {
    let mut at = start + 1;
    while let Some(&byte) = bytes.get(at) {
        if !continues_word(byte) {
            break;
        }
        if let Some(delimiter) = delimiter
            && delimiter.matches(bytes, at, start)
        {
            break;
        }
        at += 1;
    }
    at
}

pub(super) fn quoted(bytes: &[u8], start: usize, quote: u8, backslash_escapes: bool) -> Scan {
    let mut at = start + 1;
    while let Some(&byte) = bytes.get(at) {
        if byte == quote {
            if bytes.get(at + 1) != Some(&quote) {
                return closed(at + 1);
            }
            at += 2;
        } else if backslash_escapes && byte == b'\\' {
            at += 2;
        } else {
            at += 1;
        }
    }
    open(bytes)
}

pub(super) fn bracketed(bytes: &[u8], start: usize) -> Scan {
    match bytes[start..].iter().position(|&byte| byte == b']') {
        Some(close) => closed(start + close + 1),
        None => open(bytes),
    }
}

pub(super) fn line_end(bytes: &[u8], start: usize) -> usize {
    match bytes[start..].iter().position(|&byte| byte == b'\n') {
        Some(newline) => start + newline,
        None => bytes.len(),
    }
}

pub(super) fn line_comment(bytes: &[u8], start: usize, ends_at_return: bool) -> usize {
    let ends = |&byte: &u8| byte == b'\n' || (ends_at_return && byte == b'\r');
    bytes[start..]
        .iter()
        .position(ends)
        .map_or(bytes.len(), |end| start + end)
}

pub(super) fn block_comment(bytes: &[u8], start: usize, nested: bool) -> Scan {
    let mut depth = 1usize;
    let mut at = start + 2;
    while let Some(&byte) = bytes.get(at) {
        let next = bytes.get(at + 1).copied();
        if byte == b'*' && next == Some(b'/') {
            depth -= 1;
            at += 2;
            if depth == 0 {
                return closed(at);
            }
        } else if nested && byte == b'/' && next == Some(b'*') {
            depth += 1;
            at += 2;
        } else {
            at += 1;
        }
    }
    open(bytes)
}

pub(super) fn dollar_quote(bytes: &[u8], start: usize) -> Result<Scan, usize> {
    let mut at = start + 1;
    match bytes.get(at) {
        Some(b'$') => {}
        Some(&byte) if starts_word(byte) => {
            at += 1;
            while bytes.get(at).is_some_and(|&byte| byte != b'$' && continues_word(byte)) {
                at += 1;
            }
            if bytes.get(at) != Some(&b'$') {
                return Err(at);
            }
        }
        _ => return Err(at),
    }
    let tag = &bytes[start..=at];
    at += 1;
    while let Some(&byte) = bytes.get(at) {
        if byte == b'$' && bytes[at..].starts_with(tag) {
            return Ok(closed(at + tag.len()));
        }
        at += 1;
    }
    Ok(open(bytes))
}
