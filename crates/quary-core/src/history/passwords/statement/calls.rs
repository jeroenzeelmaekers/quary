//! The calls in a statement about rows whose arguments are secrets, and what else is one in it.

use std::ops::Range;

use crate::split::pieces::PieceKind;

use super::super::connection::{self, Trust, is_one_of};
use super::super::{Hit, is_secret};
use super::{Reading, Statement, first_secret, is_nearly_secret};

/// How many pieces of an argument can spell the name of a setting.
const SETTING_NAME: usize = 8;

/// What the function before a parenthesis does with its arguments.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    Other,
    /// Gives a setting a value.
    Sets,
    /// Is called after a secret, such as `PASSWORD(…)` and `set_password(…)`.
    IsSecret,
    /// Connects to another database.
    Connects,
}

struct Call {
    kind: Kind,
    open: usize,
    commas: Vec<usize>,
    /// A literal in it names a secret.
    names_secret: bool,
}

impl Statement<'_> {
    /// The values a statement about rows gives as a secret: those a column with a secret's name is
    /// given or compared with, those of a setting or function with such a name, all that a call
    /// connects with when it names a secret, and the literal right after `PASSWORD` or `IDENTIFIED
    /// BY`. In a text that need not be SQL, numbers are no values.
    pub fn secrets_of_data(&self) -> Vec<Hit> {
        let mut secret = self.secret_arguments();
        secret.extend(self.secret_columns());
        let is_secret_piece = self.covered(&secret);
        let takes_numbers = self.reading != Reading::Prose || self.is_data();
        let mut hits = self.literals(|at| {
            let is_secret = is_secret_piece[at] && !self.is_secret_key(at);
            match self.is_literal(at) {
                true => is_secret || self.follows_password(at),
                false => is_secret && takes_numbers,
            }
        });
        hits.extend(self.strings_in_double_quotes());
        hits
    }

    /// For every piece, whether one of `ranges` holds it.
    pub(super) fn covered(&self, ranges: &[Range<usize>]) -> Vec<bool> {
        let mut starts = vec![0_usize; self.pieces.len() + 1];
        let mut ends = starts.clone();
        for range in ranges.iter().filter(|range| range.start < range.end) {
            starts[range.start] += 1;
            ends[range.end] += 1;
        }
        let mut open = 0;
        (0..self.pieces.len())
            .map(|at| {
                open = open + starts[at] - ends[at];
                open > 0
            })
            .collect()
    }

    fn follows_password(&self, at: usize) -> bool {
        let identified = |back: usize| at.checked_sub(back).is_some_and(|before| self.is_identified(before));
        self.word_before(at, 1, &["PASSWORD"])
            || (self.word_before(at, 1, &["TO"]) && self.word_before(at, 2, &["PASSWORD"]))
            || (self.word_before(at, 1, &["BY"]) && identified(2))
            || (self.word_before(at, 1, &["BY", "AS", "USING"]) && identified(4))
    }

    fn kind_of_call(&self, open: usize) -> Kind {
        let Some(name) = open.checked_sub(1).filter(|name| self.is_word_or_name(*name)) else {
            return Kind::Other;
        };
        let name = self.content(name);
        if is_one_of(&name, &["set_config", "sp_set_session_context"]) {
            Kind::Sets
        } else if connects(&name) {
            Kind::Connects
        } else if is_secret(&name) {
            Kind::IsSecret
        } else {
            Kind::Other
        }
    }

    pub(super) fn is_word_or_name(&self, at: usize) -> bool {
        self.is(at, PieceKind::Word) || self.is(at, PieceKind::Name)
    }

    fn secret_arguments(&self) -> Vec<Range<usize>> {
        let mut found = Vec::new();
        let mut calls: Vec<Call> = Vec::new();
        for at in 0..self.pieces.len() {
            if self.symbol(at, "(") {
                calls.push(Call {
                    kind: self.kind_of_call(at),
                    open: at,
                    commas: Vec::new(),
                    names_secret: false,
                });
            } else if self.symbol(at, ")") {
                self.end_call(&mut calls, at, &mut found);
            } else if let Some(call) = calls.last_mut() {
                if self.symbol(at, ",") {
                    call.commas.push(at);
                }
                call.names_secret |= self
                    .is_literal(at)
                    .then(|| self.said(at))
                    .flatten()
                    .is_some_and(|said| {
                        first_secret(&said, is_secret).is_some() || !connection::find(&said, Trust::Certain).is_empty()
                    });
            }
        }
        while !calls.is_empty() {
            self.end_call(&mut calls, self.pieces.len(), &mut found);
        }
        found
    }

    fn end_call(&self, calls: &mut Vec<Call>, close: usize, found: &mut Vec<Range<usize>>) {
        let Some(call) = calls.pop() else { return };
        if let Some(outer) = calls.last_mut() {
            outer.names_secret |= call.names_secret;
        }
        let all = call.open + 1..close;
        match call.kind {
            Kind::Other => {}
            Kind::Sets => {
                if let Some(name) = self.secret_setting(&call, close) {
                    found.push(all.start..name.start);
                    found.push(name.end..all.end);
                }
            }
            Kind::IsSecret => found.push(all),
            Kind::Connects if call.names_secret => found.push(all),
            Kind::Connects => {}
        }
    }

    /// The argument of `call` that names its setting, when that is a secret's name.
    fn secret_setting(&self, call: &Call, close: usize) -> Option<Range<usize>> {
        let starts = std::iter::once(call.open)
            .chain(call.commas.iter().copied())
            .map(|at| at + 1);
        let ends = call.commas.iter().copied().chain(std::iter::once(close));
        let arguments: Vec<Range<usize>> = starts.zip(ends).map(|(start, end)| start..end).collect();
        let first = arguments.first().filter(|first| self.label(first.start).is_none());
        let labelled = arguments.iter().find(|argument| {
            self.label(argument.start)
                .is_some_and(|label| self.word(label, &["setting_name", "key"]))
        });
        let argument = labelled.or(first)?.clone();
        let spelled: String = argument
            .clone()
            .take(SETTING_NAME)
            .filter(|at| self.is_literal(*at))
            .map(|at| super::decoded(self.text, &self.pieces[at]))
            .collect();
        first_secret(&spelled, |name| is_secret(name) || is_nearly_secret(name)).map(|_| argument)
    }

    /// The name before `=>`, `:=` or `=` when the argument at `at` has one.
    fn label(&self, at: usize) -> Option<usize> {
        let name = if self.symbol(at, "@") { at + 1 } else { at };
        let is_label = self.is(name, PieceKind::Word) && (self.symbol(name + 1, "=") || self.symbol(name + 1, ":"));
        is_label.then_some(name)
    }

    /// For every piece, whether it is an argument of a function that connects to a database,
    /// however deep.
    pub fn arguments(&self) -> Vec<Trust> {
        let mut calls: Vec<Trust> = Vec::new();
        let trust_of = |calls: &[Trust]| calls.last().copied().unwrap_or(Trust::Nothing);
        (0..self.pieces.len())
            .map(|at| {
                if self.symbol(at, "(") {
                    let connects = at > 0 && connects(&self.content(at - 1));
                    calls.push(if connects {
                        Trust::IfItStartsAsOne
                    } else {
                        trust_of(&calls)
                    });
                } else if self.symbol(at, ")") {
                    calls.pop();
                }
                trust_of(&calls)
            })
            .collect()
    }
}

fn connects(function: &str) -> bool {
    let name = function.to_ascii_lowercase();
    ["dblink", "odbc_", "postgres_", "mysql_", "openrowset", "opendatasource"]
        .iter()
        .any(|start| name.starts_with(start))
}
