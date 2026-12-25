//! A list of values as a person types it into one field: `packed, shipped, 'on hold, late'`.

const QUOTES: [char; 2] = ['\'', '"'];

/// The values in `text`, which commas separate. A value in single or double quotes keeps its
/// commas and the spaces around it, with a quote inside it written twice; an empty one counts
/// only in quotes.
pub fn values(text: &str) -> Vec<String> {
    let mut found = Vec::new();
    let mut rest = Some(text);
    while let Some(text) = rest {
        let text = text.trim_start();
        if let Some((value, after)) = quoted(text) {
            found.push(value);
            rest = after;
            continue;
        }
        let (plain, after) = match text.split_once(',') {
            Some((plain, after)) => (plain, Some(after)),
            None => (text, None),
        };
        let plain = plain.trim_end();
        if !plain.is_empty() {
            found.push(plain.to_owned());
        }
        rest = after;
    }
    found
}

/// The quoted value `text` starts with, and what follows the comma after it. `None` when it does
/// not start with one, or when more than a comma follows the closing quote.
fn quoted(text: &str) -> Option<(String, Option<&str>)> {
    let quote = text.chars().next().filter(|c| QUOTES.contains(c))?;
    let mut value = String::new();
    let mut chars = text.char_indices().skip(1).peekable();
    while let Some((at, c)) = chars.next() {
        if c != quote {
            value.push(c);
        } else if chars.next_if(|(_, next)| *next == quote).is_some() {
            value.push(quote);
        } else {
            let after = text[at + quote.len_utf8()..].trim_start();
            return if after.is_empty() {
                Some((value, None))
            } else {
                Some((value, Some(after.strip_prefix(',')?)))
            };
        }
    }
    None
}

/// `values` as [`values`](fn@values) reads them back.
pub fn listed<T: AsRef<str>>(values: &[T]) -> String {
    let written: Vec<String> = values
        .iter()
        .map(|value| {
            let value = value.as_ref();
            let plain =
                !value.is_empty() && value.trim() == value && !value.contains(',') && !value.starts_with(QUOTES);
            if plain {
                value.to_owned()
            } else {
                format!("'{}'", value.replace('\'', "''"))
            }
        })
        .collect();
    written.join(", ")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn commas_separate_values_and_the_spaces_around_them_go() {
        assert_eq!(values("packed, shipped ,returned"), ["packed", "shipped", "returned"]);
        assert_eq!(values("one two"), ["one two"]);
        assert_eq!(values("1,,2,"), ["1", "2"]);
        assert!(values("").is_empty());
        assert!(values(" , ").is_empty());
    }

    #[test]
    fn quotes_keep_commas_spaces_and_the_empty_value() {
        assert_eq!(values("'a, b', \" c \", ''"), ["a, b", " c ", ""]);
        assert_eq!(values("'it''s', \"say \"\"hi\"\"\""), ["it's", "say \"hi\""]);
    }

    #[test]
    fn a_quote_that_does_not_wrap_the_value_is_a_character_of_it() {
        assert_eq!(values("it's, 5'"), ["it's", "5'"]);
        assert_eq!(values("'t is, 'a'b"), ["'t is", "'a'b"]);
    }

    #[test]
    fn a_written_list_reads_back_the_same() {
        for list in [vec!["1", "2"], vec!["a, b", " c", "", "it's", "'t is", "\"x\"", "é,ü"]] {
            assert_eq!(values(&listed(&list)), list);
        }
        assert_eq!(listed(&["packed", "shipped"]), "packed, shipped");
    }
}
