use super::scan;

const LONGEST: usize = 15;

#[derive(Clone)]
pub(super) struct Delimiter {
    text: Vec<u8>,
    starts_word: bool,
    ends_word: bool,
}

fn joins_word(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'$') || byte >= 0x80
}

fn is_word_char(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

impl Delimiter {
    pub fn new(text: &[u8]) -> Option<Delimiter> {
        if text.len() > LONGEST {
            return None;
        }
        let chars = String::from_utf8_lossy(text);
        Some(Delimiter {
            text: text.to_vec(),
            starts_word: chars.chars().next().is_some_and(is_word_char),
            ends_word: chars.chars().next_back().is_some_and(is_word_char),
        })
    }

    pub fn len(&self) -> usize {
        self.text.len()
    }

    pub fn matches(&self, bytes: &[u8], at: usize, draft_start: usize) -> bool {
        let end = at + self.text.len();
        bytes[at..].starts_with(&self.text)
            && !(self.starts_word && at > draft_start && joins_word(bytes[at - 1]))
            && !(self.ends_word && bytes.get(end).is_some_and(|&byte| joins_word(byte)))
    }
}

pub(super) fn argument(bytes: &[u8], start: usize) -> (usize, usize) {
    let mut from = start;
    while matches!(bytes.get(from), Some(b' ' | b'\t')) {
        from += 1;
    }
    let mut to = from;
    while bytes.get(to).is_some_and(|&byte| !scan::is_space(byte)) {
        to += 1;
    }
    (from, to)
}
