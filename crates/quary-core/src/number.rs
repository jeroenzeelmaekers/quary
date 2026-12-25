//! Comparing numbers as the text a server sent, whatever their size: a `bigint` or a `numeric` holds
//! more digits than an `f64` tells apart.

use std::cmp::Ordering;

use crate::dialect::is_plain_number;

/// Orders `a` and `b` by the numbers they write, `NaN` last as Postgres has it. What is not a number, such
/// as an amount with its currency, follows the numbers in the order of its text.
pub fn compare(a: &str, b: &str) -> Ordering {
    match (Number::read(a), Number::read(b)) {
        (Some(x), Some(y)) => x.compare(&y),
        (Some(_), None) => Ordering::Less,
        (None, Some(_)) => Ordering::Greater,
        (None, None) => a.cmp(b),
    }
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Kind {
    NegativeInfinity,
    Negative,
    Zero,
    Positive,
    Infinity,
    NotANumber,
}

/// A number as its first digit that is not 0 and those after it, and how many digits come before its
/// decimal point: `0.0120` has the digits `12` and the point at -1.
struct Number<'a> {
    kind: Kind,
    whole: &'a str,
    fraction: &'a str,
    point: i64,
}

impl<'a> Number<'a> {
    fn read(text: &'a str) -> Option<Number<'a>> {
        let special = |kind| Number {
            kind,
            whole: "",
            fraction: "",
            point: 0,
        };
        match text {
            "NaN" => return Some(special(Kind::NotANumber)),
            "Infinity" => return Some(special(Kind::Infinity)),
            "-Infinity" => return Some(special(Kind::NegativeInfinity)),
            _ if !is_plain_number(text) => return None,
            _ => {}
        }
        let (kind, unsigned) = match text.strip_prefix('-') {
            Some(rest) => (Kind::Negative, rest),
            None => (Kind::Positive, text),
        };
        let (mantissa, exponent) = match unsigned.split_once(['e', 'E']) {
            Some((mantissa, exponent)) => (mantissa, exponent.parse::<i32>().ok()?),
            None => (unsigned, 0),
        };
        let (whole, fraction) = mantissa.split_once('.').unwrap_or((mantissa, ""));
        let whole = whole.trim_start_matches('0');
        let digits = if whole.is_empty() {
            fraction.trim_start_matches('0')
        } else {
            fraction
        };
        if whole.is_empty() && digits.is_empty() {
            return Some(special(Kind::Zero));
        }
        let before = whole.len() as i64 - (fraction.len() - digits.len()) as i64;
        Some(Number {
            kind,
            whole,
            fraction: digits,
            point: before + i64::from(exponent),
        })
    }

    fn compare(&self, other: &Number<'_>) -> Ordering {
        self.kind.cmp(&other.kind).then_with(|| match self.kind {
            Kind::Positive => self.compare_size(other),
            Kind::Negative => other.compare_size(self),
            _ => Ordering::Equal,
        })
    }

    fn compare_size(&self, other: &Number<'_>) -> Ordering {
        self.point.cmp(&other.point).then_with(|| {
            let (mut ours, mut theirs) = (self.digits(), other.digits());
            loop {
                match (ours.next(), theirs.next()) {
                    (None, None) => return Ordering::Equal,
                    (x, y) => match x.unwrap_or(b'0').cmp(&y.unwrap_or(b'0')) {
                        Ordering::Equal => {}
                        unequal => return unequal,
                    },
                }
            }
        })
    }

    fn digits(&self) -> impl Iterator<Item = u8> {
        self.whole.bytes().chain(self.fraction.bytes())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbers_of_any_size_and_spelling_are_in_order() {
        let ordered = [
            "-Infinity",
            "-1e400",
            "-9007199254740993",
            "-9007199254740992",
            "-10",
            "-9.5",
            "-0.001",
            "0",
            "1e-7",
            "0.000999",
            "0.001",
            "0.01",
            "1",
            "1.00000000000000000000000000000000001",
            "9",
            "10",
            "9007199254740992",
            "9007199254740993",
            "9223372036854775806",
            "9223372036854775807",
            "123456789012345678901234567890.1",
            "123456789012345678901234567890.12",
            "1.7976931348623157e+308",
            "1e400",
            "Infinity",
            "NaN",
            "$1.00",
            "$2.00",
        ];
        for (i, a) in ordered.iter().enumerate() {
            for (j, b) in ordered.iter().enumerate() {
                assert_eq!(compare(a, b), i.cmp(&j), "{a} and {b}");
            }
        }
    }

    #[test]
    fn a_number_is_equal_to_itself_written_otherwise() {
        for (a, b) in [
            ("0", "-0"),
            ("0.00", "0e5"),
            ("1.50", "1.5"),
            ("007", "7"),
            ("1500", "1.5e3"),
            ("0.0120", "1.2e-02"),
            ("1E+2", "100.0"),
        ] {
            assert_eq!(compare(a, b), Ordering::Equal, "{a} and {b}");
            assert_eq!(compare(b, a), Ordering::Equal, "{b} and {a}");
        }
    }
}
