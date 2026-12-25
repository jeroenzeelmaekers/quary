//! The values a cell of a boolean or an enum can have, which its editor lists: typing narrows the
//! list, the arrow keys go through it, and Return takes the one that is marked.

use quary_core::changes::NewValue;
use quary_core::form::{Form, Misfit, boolean};

#[derive(Clone, Debug, PartialEq, Eq)]
struct Choice {
    label: String,
    /// `None` for `NULL`.
    value: Option<String>,
}

impl Choice {
    fn new(value: &str) -> Choice {
        Choice {
            label: value.to_owned(),
            value: Some(value.to_owned()),
        }
    }
}

/// What can be chosen for a cell. A place among them is an index in the order they are listed in
/// before anything is typed.
#[derive(Clone, Debug)]
pub struct Choices {
    all: Vec<Choice>,
    is_bool: bool,
    /// What the cell holds, unless that is a default or a value the type does not have.
    current: Option<usize>,
    /// Where the arrow keys went, and the text they went there from: other text starts over.
    moved: Option<(usize, Option<String>)>,
}

impl Choices {
    /// The choices of a column whose values are written as `form` or are one of `labels`, `None`
    /// when it can hold more than can be listed.
    pub fn new(form: Form, labels: &[String], nullable: bool) -> Option<Choices> {
        let is_bool = form == Form::Bool;
        let mut all: Vec<Choice> = if is_bool {
            ["true", "false"].map(Choice::new).into()
        } else {
            labels.iter().map(|label| Choice::new(label)).collect()
        };
        if all.is_empty() {
            return None;
        }
        if nullable {
            all.push(Choice {
                label: "NULL".to_owned(),
                value: None,
            });
        }
        Some(Choices {
            all,
            is_bool,
            current: None,
            moved: None,
        })
    }

    /// Marks what the cell holds, `None` for `NULL`, and returns how it is listed.
    pub fn hold(&mut self, value: Option<&str>) -> Option<&str> {
        self.current = match value {
            Some(text) => self.meant(text),
            None => self.all.iter().position(|choice| choice.value.is_none()),
        };
        self.current.filter(|_| value.is_some()).map(|at| self.label(at))
    }

    /// The choice `text` names in full, or a boolean in another spelling.
    fn meant(&self, text: &str) -> Option<usize> {
        let named = |choice: &Choice| choice.label == text;
        let is_same = |choice: &Choice| {
            let value = choice.value.as_deref().and_then(boolean);
            self.is_bool && value.is_some() && value == boolean(text)
        };
        let find = |is: &dyn Fn(&Choice) -> bool| self.all.iter().position(is);
        find(&named).or_else(|| find(&is_same))
    }

    /// The places of the choices listed once `typed` is typed, all of them while that is `None`.
    pub fn listed(&self, typed: Option<&str>) -> Vec<usize> {
        let Some(typed) = typed else {
            return (0..self.all.len()).collect();
        };
        let (meant, typed) = (self.meant(typed), typed.to_lowercase());
        let is_listed = |&at: &usize| Some(at) == meant || self.all[at].label.to_lowercase().contains(&typed);
        (0..self.all.len()).filter(is_listed).collect()
    }

    /// The choice that is marked, which Return takes: where the arrow keys went, or else the one that
    /// is `typed` or starts with it. One that only contains it is another value, so it is listed but has
    /// to be gone to.
    pub fn marked(&self, typed: Option<&str>) -> Option<usize> {
        if let Some(at) = self.moved_to(typed) {
            return Some(at);
        }
        let Some(typed) = typed else {
            return self.current;
        };
        if typed.is_empty() {
            return None;
        }
        let start = typed.to_lowercase();
        let starts = |&at: &usize| self.all[at].label.to_lowercase().starts_with(&start);
        let listed = self.listed(Some(typed));
        self.meant(typed).or_else(|| listed.into_iter().find(starts))
    }

    /// The choice for an editor that is left without Return: one that was gone to or is written in
    /// full, never one that only fits what was typed so far.
    pub fn settled(&self, typed: Option<&str>) -> Option<usize> {
        match self.moved_to(typed) {
            Some(at) => Some(at),
            None => typed.map_or(self.current, |typed| self.meant(typed)),
        }
    }

    fn moved_to(&self, typed: Option<&str>) -> Option<usize> {
        let (at, from) = self.moved.as_ref()?;
        (typed == from.as_deref()).then_some(*at)
    }

    /// Marks the choice at `at` for as long as `typed` stays as it is.
    pub fn go_to(&mut self, at: usize, typed: Option<&str>) {
        if at < self.all.len() {
            self.moved = Some((at, typed.map(str::to_owned)));
        }
    }

    /// Marks the next choice listed for `typed`, or the one before.
    pub fn step(&mut self, down: bool, typed: Option<&str>) {
        let listed = self.listed(typed);
        let marked = self.marked(typed);
        let place = marked.and_then(|marked| listed.iter().position(|&at| at == marked));
        let last = listed.len().saturating_sub(1);
        let next = match (place, down) {
            (Some(place), true) => (place + 1).min(last),
            (Some(place), false) => place.saturating_sub(1),
            (None, true) => 0,
            (None, false) => last,
        };
        if let Some(&at) = listed.get(next) {
            self.go_to(at, typed);
        }
    }

    /// Whether the cell holds the choice at `at` already.
    pub fn is_current(&self, at: usize) -> bool {
        self.current == Some(at)
    }

    pub fn label(&self, at: usize) -> &str {
        &self.all[at].label
    }

    pub fn is_null(&self, at: usize) -> bool {
        self.all[at].value.is_none()
    }

    /// What the cell becomes with the choice at `at`.
    pub fn value(&self, at: usize) -> NewValue {
        match &self.all[at].value {
            Some(value) => NewValue::value(value.as_str()),
            None => NewValue::Null,
        }
    }

    /// How many characters the longest label has.
    pub fn longest(&self) -> usize {
        let lengths = self.all.iter().map(|choice| choice.label.chars().count());
        lengths.max().unwrap_or_default()
    }

    /// Lists `labels` in place of the ones the type had before; what was marked stays so.
    pub fn relabel(&mut self, labels: &[String]) {
        let nullable = self.all.iter().any(|choice| choice.value.is_none());
        let Some(new) = Choices::new(Form::Any, labels, nullable).filter(|_| !self.is_bool) else {
            return;
        };
        let place = |at: usize| {
            let choice = self.all.get(at)?;
            new.all.iter().position(|other| other == choice)
        };
        let current = self.current.and_then(place);
        let moved = self
            .moved
            .as_ref()
            .and_then(|(at, from)| Some((place(*at)?, from.clone())));
        *self = Choices { current, moved, ..new };
    }

    /// Why `typed`, which names no choice, is not one.
    pub fn refusal(&self, typed: &str) -> String {
        if self.is_bool {
            Misfit::NotABoolean.to_string()
        } else {
            format!("\"{typed}\" is not in the list as it was read. Refresh the table if it was added since.")
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn moods(value: Option<&str>) -> Choices {
        let labels = ["happy", "unhappy", "Happy hour", "NULL"].map(str::to_owned);
        let mut choices = Choices::new(Form::Any, &labels, true).expect("an enum can be listed");
        choices.hold(value);
        choices
    }

    fn booleans(nullable: bool) -> Choices {
        Choices::new(Form::Bool, &[], nullable).expect("a boolean can be listed")
    }

    #[test]
    fn a_type_with_more_values_than_can_be_listed_has_no_choices() {
        assert!(Choices::new(Form::Any, &[], true).is_none());
        assert!(Choices::new(Form::Uuid, &[], true).is_none());
        assert_eq!(booleans(false).listed(None).len(), 2);
        assert_eq!(booleans(true).listed(None).len(), 3);
    }

    #[test]
    fn what_the_cell_holds_is_marked_until_something_is_typed() {
        let mut choices = booleans(true);
        assert_eq!(choices.hold(Some("f")), Some("false"));
        assert_eq!(choices.marked(None), Some(1));
        assert_eq!(choices.hold(None), None);
        assert!(choices.marked(None).is_some_and(|at| choices.is_null(at)));
        assert_eq!(moods(Some("gone")).marked(None), None);
    }

    #[test]
    fn typing_narrows_the_list_and_marks_the_closest() {
        let choices = moods(Some("unhappy"));
        assert_eq!(choices.listed(Some("HAP")), [0, 1, 2]);
        assert_eq!(choices.marked(Some("hap")), Some(0));
        assert_eq!(choices.marked(Some("happy h")), Some(2));
        assert_eq!(choices.listed(Some("ppy")), [0, 1, 2]);
        assert_eq!(choices.marked(Some("ppy")), None, "a part of a label is another value");
        assert_eq!((choices.listed(Some("x")), choices.marked(Some("x"))), (vec![], None));
        assert_eq!(choices.marked(Some("")), None, "an emptied editor means nothing yet");
    }

    #[test]
    fn a_value_that_only_contains_what_was_typed_has_to_be_gone_to() {
        let labels = ["unpaid", "refunded"].map(str::to_owned);
        let mut choices = Choices::new(Form::Any, &labels, false).expect("an enum can be listed");
        assert_eq!(choices.marked(Some("paid")), None);
        choices.step(true, Some("paid"));
        assert_eq!(choices.marked(Some("paid")), Some(0));
        for typed in ["e", "r", "u", "l", "s", "ul"] {
            assert_eq!(booleans(true).marked(Some(typed)), None, "{typed}");
        }
        assert_eq!(booleans(true).marked(Some("n")), Some(1), "no comes before NULL");
    }

    #[test]
    fn labels_read_again_keep_what_was_marked() {
        let mut choices = moods(Some("unhappy"));
        choices.go_to(2, Some("h"));
        choices.relabel(&["new", "Happy hour", "unhappy"].map(str::to_owned));
        assert_eq!(choices.listed(None).len(), 4, "NULL stays");
        assert_eq!((choices.marked(Some("h")), choices.marked(None)), (Some(1), Some(2)));
        assert_eq!(choices.settled(Some("new")), Some(0));
        let mut booleans = booleans(false);
        booleans.relabel(&["new".to_owned()]);
        assert_eq!(booleans.listed(Some("new")), [0; 0]);
    }

    #[test]
    fn a_label_that_reads_null_goes_before_the_null_it_is_not() {
        let choices = moods(None);
        let marked = choices.marked(Some("NULL")).expect("the label is listed");
        assert_eq!(choices.value(marked), NewValue::value("NULL"));
        let booleans = booleans(true);
        let marked = booleans.marked(Some("nu")).expect("NULL is listed");
        assert_eq!(booleans.value(marked), NewValue::Null);
    }

    #[test]
    fn a_boolean_can_be_typed_in_any_spelling() {
        let choices = booleans(true);
        for (typed, value) in [
            ("t", "true"),
            ("1", "true"),
            ("yes", "true"),
            ("n", "false"),
            ("OFF", "false"),
        ] {
            let marked = choices.marked(Some(typed)).expect("the spelling is known");
            assert_eq!(choices.value(marked), NewValue::value(value), "{typed}");
            assert!(choices.listed(Some(typed)).contains(&marked), "{typed} is listed");
            assert_eq!(choices.settled(Some(typed)), Some(marked));
        }
        assert_eq!(choices.marked(Some("maybe")), None);
    }

    #[test]
    fn an_editor_that_is_left_takes_only_what_was_written_in_full_or_gone_to() {
        let mut choices = moods(Some("unhappy"));
        assert_eq!(choices.settled(None), Some(1));
        assert_eq!(choices.settled(Some("hap")), None);
        assert_eq!(choices.settled(Some("happy")), Some(0));
        choices.step(true, Some("hap"));
        assert_eq!(choices.settled(Some("hap")), Some(1));
    }

    #[test]
    fn the_arrow_keys_go_through_what_is_listed_and_stop_at_its_ends() {
        let mut choices = moods(None);
        choices.hold(Some("happy"));
        let mut go = |down, typed| {
            choices.step(down, typed);
            choices.marked(typed)
        };
        assert_eq!(go(false, None), Some(0));
        assert_eq!(go(true, None), Some(1));
        assert_eq!(go(true, Some("happy")), Some(1), "another text starts over");
        assert_eq!(go(true, Some("happy")), Some(2));
        assert_eq!(go(true, Some("happy")), Some(2));
        assert_eq!(go(true, Some("")), Some(0));
        assert_eq!(go(true, Some("x")), None);
    }
}
