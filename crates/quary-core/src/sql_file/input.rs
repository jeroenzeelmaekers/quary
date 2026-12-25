//! The first bytes of a file, which tell a text file from the others a user can pick.

use std::io::{Chain, Cursor, Read};

use crate::error::DbError;

const HEAD: u64 = 512;
const UTF8_MARK: &[u8] = b"\xEF\xBB\xBF";

/// `input` without the byte order mark some editors write, unless it starts as a file that is not
/// UTF-8 text does.
pub fn text<R: Read>(mut input: R) -> Result<Chain<Cursor<Vec<u8>>, R>, DbError> {
    let mut head = Vec::new();
    input
        .by_ref()
        .take(HEAD)
        .read_to_end(&mut head)
        .map_err(|err| super::unreadable(&err))?;
    if let Some((message, hint)) = not_text(&head) {
        return Err(DbError {
            hint: Some(hint.to_owned()),
            ..DbError::new(message)
        });
    }
    if head.starts_with(UTF8_MARK) {
        head.drain(..UTF8_MARK.len());
    }
    Ok(Cursor::new(head).chain(input))
}

fn not_text(head: &[u8]) -> Option<(&'static str, &'static str)> {
    if head.starts_with(b"PGDMP") {
        return Some((
            "This is a pg_dump archive, not a SQL file",
            "Restore it with pg_restore, or turn it into SQL with pg_restore --file.",
        ));
    }
    if head.starts_with(b"\xFF\xFE") || head.starts_with(b"\xFE\xFF") {
        return Some((
            "The file is UTF-16, not UTF-8",
            "Save the file as UTF-8 and run it again.",
        ));
    }
    if head.starts_with(b"\x1F\x8B") {
        return Some((
            "The file is compressed with gzip",
            "Decompress it and run the SQL file inside.",
        ));
    }
    if head.contains(&0) {
        return Some((
            "The file is not UTF-8 text: it holds zero bytes",
            "Restore a tar archive of pg_dump with pg_restore, and save a UTF-16 file as UTF-8.",
        ));
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read(bytes: &[u8]) -> Result<Vec<u8>, DbError> {
        let mut all = Vec::new();
        text(bytes)?.read_to_end(&mut all).expect("memory is readable");
        Ok(all)
    }

    #[test]
    fn a_byte_order_mark_is_left_out_and_everything_else_stays() {
        assert_eq!(read(b"\xEF\xBB\xBFselect 1").as_deref(), Ok(&b"select 1"[..]));
        assert_eq!(read(b"select 1").as_deref(), Ok(&b"select 1"[..]));
        assert_eq!(read(b"x").as_deref(), Ok(&b"x"[..]));
        assert_eq!(read(b"").as_deref(), Ok(&b""[..]));
    }

    #[test]
    fn a_file_that_is_no_text_is_refused_by_what_it_is() {
        for (bytes, word) in [
            (&b"PGDMP\x01\x10"[..], "pg_restore"),
            (&b"\xFF\xFEs\0e\0"[..], "UTF-8"),
            (&b"\x1F\x8B\x08\0\0"[..], "Decompress"),
            (&b"s\0e\0t\0"[..], "UTF-16"),
            (&b"toc.dat\0\0\0"[..], "pg_restore"),
        ] {
            let hint = read(bytes).expect_err("it is not text").hint.unwrap_or_default();
            assert!(hint.contains(word), "{hint}");
        }
    }
}
