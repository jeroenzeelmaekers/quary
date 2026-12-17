pub(crate) const USERINFO: &[u8] = b"";
pub(crate) const PATH: &[u8] = b"/";
pub(crate) const FILE_PATH: &[u8] = b"/:";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum DecodeProblem {
    BadEscape,
    ControlCharacter,
    NotUtf8,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct DecodeError {
    pub problem: DecodeProblem,
    pub offset: usize,
}

fn is_unreserved(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'.' | b'_' | b'~')
}

pub(crate) fn encode(input: &str, keep: &[u8]) -> String {
    let mut out = String::with_capacity(input.len());
    for byte in input.bytes() {
        if is_unreserved(byte) || keep.contains(&byte) {
            out.push(char::from(byte));
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    out
}

fn hex_value(byte: u8) -> Option<u8> {
    char::from(byte).to_digit(16).and_then(|digit| u8::try_from(digit).ok())
}

pub(crate) fn decode(input: &str) -> Result<String, DecodeError> {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut sources = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        let byte = bytes[index];
        if byte != b'%' {
            out.push(byte);
            sources.push(index);
            index += 1;
            continue;
        }
        let high = bytes.get(index + 1).copied().and_then(hex_value);
        let low = bytes.get(index + 2).copied().and_then(hex_value);
        let (Some(high), Some(low)) = (high, low) else {
            return Err(DecodeError {
                problem: DecodeProblem::BadEscape,
                offset: index,
            });
        };
        let decoded = high * 16 + low;
        if decoded.is_ascii_control() {
            return Err(DecodeError {
                problem: DecodeProblem::ControlCharacter,
                offset: index,
            });
        }
        out.push(decoded);
        sources.push(index);
        index += 3;
    }
    String::from_utf8(out).map_err(|error| DecodeError {
        problem: DecodeProblem::NotUtf8,
        offset: sources.get(error.utf8_error().valid_up_to()).copied().unwrap_or(0),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn encodes_everything_outside_the_unreserved_set() {
        let cases = [
            ("plain-Name_1.~", USERINFO, "plain-Name_1.~"),
            ("p@ss:w/rd?#%", USERINFO, "p%40ss%3Aw%2Frd%3F%23%25"),
            ("a b+c", USERINFO, "a%20b%2Bc"),
            ("héllo", USERINFO, "h%C3%A9llo"),
            ("/var/lib/my db.sqlite", PATH, "/var/lib/my%20db.sqlite"),
            (":memory:", FILE_PATH, ":memory:"),
            ("", USERINFO, ""),
        ];
        for (input, keep, expected) in cases {
            assert_eq!(encode(input, keep), expected, "{input}");
        }
    }

    #[test]
    fn decodes_what_it_encodes() {
        for input in ["", "plain", "p@ss:w/rd?#%", "héllo wörld", "日本語", "a+b", "100%"] {
            assert_eq!(decode(&encode(input, USERINFO)), Ok(input.to_string()));
        }
        assert_eq!(decode("a+b"), Ok("a+b".to_string()));
        assert_eq!(decode("%7e%7E"), Ok("~~".to_string()));
    }

    #[test]
    fn rejects_bad_escapes_control_characters_and_invalid_utf8() {
        let cases = [
            ("ab%", DecodeProblem::BadEscape, 2),
            ("ab%4", DecodeProblem::BadEscape, 2),
            ("%zz", DecodeProblem::BadEscape, 0),
            ("a%+1", DecodeProblem::BadEscape, 1),
            ("ab%00", DecodeProblem::ControlCharacter, 2),
            ("%0Ax", DecodeProblem::ControlCharacter, 0),
            ("%7F", DecodeProblem::ControlCharacter, 0),
            ("ab%FF", DecodeProblem::NotUtf8, 2),
            ("%C3%28", DecodeProblem::NotUtf8, 0),
            ("é%20%C3", DecodeProblem::NotUtf8, 5),
        ];
        for (input, problem, offset) in cases {
            assert_eq!(decode(input), Err(DecodeError { problem, offset }), "{input}");
        }
    }
}
