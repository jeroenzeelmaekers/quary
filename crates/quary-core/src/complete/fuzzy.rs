/// How well a name matches what was typed, best first.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum Fit {
    Exact,
    Start,
    WordStart,
    Inside,
    Scattered,
}

/// Typed text, ready to be matched against many names whatever the case of either.
pub(super) struct Pattern {
    folded: String,
}

impl Pattern {
    pub fn new(typed: &str) -> Pattern {
        Pattern {
            folded: typed.to_lowercase(),
        }
    }

    pub fn is_empty(&self) -> bool {
        self.folded.is_empty()
    }

    /// Whether `word`, in lower case, starts with what was typed.
    pub fn starts(&self, word: &str) -> bool {
        word.starts_with(&self.folded)
    }

    /// `None` when `name` does not match. One typed letter matches only the start of a word, and
    /// letters that are not together match only when the first one starts the name.
    pub fn fit(&self, name: &str) -> Option<Fit> {
        if self.is_empty() {
            return Some(Fit::Start);
        }
        let name = name.to_lowercase();
        if let Some(rest) = name.strip_prefix(&self.folded) {
            return Some(if rest.is_empty() { Fit::Exact } else { Fit::Start });
        }
        let starts_word = |&(at, _): &(usize, &str)| !name[..at].ends_with(char::is_alphanumeric);
        if name.match_indices(&self.folded).any(|found| starts_word(&found)) {
            return Some(Fit::WordStart);
        }
        let mut typed = self.folded.chars();
        let first = typed.next()?;
        if self.folded.len() == first.len_utf8() {
            return None;
        }
        if name.contains(&self.folded) {
            return Some(Fit::Inside);
        }
        let mut letters = name.chars();
        let is_scattered = letters.next() == Some(first) && typed.all(|typed| letters.any(|letter| letter == typed));
        is_scattered.then_some(Fit::Scattered)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_name_fits_better_the_closer_the_typed_text_is_to_its_start() {
        let cases = [
            ("orders", "orders", Some(Fit::Exact)),
            ("Orders", "oRDERS", Some(Fit::Exact)),
            ("ord", "orders", Some(Fit::Start)),
            ("", "orders", Some(Fit::Start)),
            ("lin", "order_lines", Some(Fit::WordStart)),
            ("l", "order_lines", Some(Fit::WordStart)),
            ("i", "order_lines", None),
            ("ines", "order_lines", Some(Fit::Inside)),
            ("ol", "order_lines", Some(Fit::Scattered)),
            ("oz", "order_lines", None),
            ("rl", "order_lines", None),
            ("éti", "Étiquettes", Some(Fit::Start)),
            ("日", "売上_日付", Some(Fit::WordStart)),
        ];
        for (typed, name, expected) in cases {
            assert_eq!(Pattern::new(typed).fit(name), expected, "{typed:?} in {name:?}");
        }
    }
}
