//! What the text of a value has to look like for the server to read it, checked before an edit is
//! staged. Only what the server surely refuses is refused here: servers read many spellings of a
//! date and of a number, so whatever is in doubt is left to them. The text itself is never changed.

use std::fmt;

use crate::json;
use crate::type_class::TypeClass;

/// How the text of a type's values is written.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Form {
    /// Nothing is known of it, so the server decides.
    #[default]
    Any,
    Bool,
    /// A whole number from `min` to `max`.
    Whole {
        min: i64,
        max: i64,
    },
    Decimal,
    Json,
    Uuid,
    Date,
    Time {
        zoned: bool,
    },
    Timestamp {
        zoned: bool,
    },
}

/// Why a text is not a value.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Misfit {
    NotABoolean,
    NotWhole,
    OutOfRange {
        min: i64,
        max: i64,
    },
    NotANumber,
    /// What is wrong at a line and a character of it, both counted from 1.
    NotJson {
        line: usize,
        character: usize,
        why: &'static str,
    },
    NotAUuid,
    NotADate,
    NotATime,
    NoSuchDay,
    NoSuchTime,
}

impl fmt::Display for Misfit {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Misfit::NotABoolean => f.write_str("This is not a boolean: use true or false"),
            Misfit::NotWhole => f.write_str("This is not a whole number"),
            Misfit::OutOfRange { min, max } => write!(f, "This column holds whole numbers from {min} to {max}"),
            Misfit::NotANumber => f.write_str("This is not a number"),
            Misfit::NotJson { line, character, why } => {
                write!(f, "Not JSON at line {line}, character {character}: {why}")
            }
            Misfit::NotAUuid => f.write_str("A UUID is 32 hexadecimal digits, with or without hyphens"),
            Misfit::NotADate => f.write_str("This is not a date"),
            Misfit::NotATime => f.write_str("This is not a time"),
            Misfit::NoSuchDay => f.write_str("The calendar has no such day"),
            Misfit::NoSuchTime => f.write_str("A day has no such time"),
        }
    }
}

/// An instant as a clock on the wall shows it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Moment {
    pub year: i32,
    pub month: u32,
    pub day: u32,
    pub hour: u32,
    pub minute: u32,
    pub second: u32,
    /// Seconds the clock is ahead of UTC.
    pub offset: i32,
}

impl Moment {
    fn date(&self) -> String {
        format!("{:04}-{:02}-{:02}", self.year, self.month, self.day)
    }

    fn time(&self, zoned: bool) -> String {
        let time = format!("{:02}:{:02}:{:02}", self.hour, self.minute, self.second);
        if !zoned {
            return time;
        }
        let sign = if self.offset < 0 { '-' } else { '+' };
        let minutes = self.offset.unsigned_abs() / 60;
        format!("{time}{sign}{:02}:{:02}", minutes / 60, minutes % 60)
    }
}

/// The words that stand for a date or a time without a digit in them.
const WORDS: &[&str] = &[
    "allballs",
    "epoch",
    "inf",
    "infinity",
    "now",
    "today",
    "tomorrow",
    "yesterday",
];

impl Form {
    /// The form of the type databases call `type_name`: `int4`, `timestamptz`.
    pub fn named(type_name: &str) -> Form {
        let whole = |min, max| Form::Whole { min, max };
        match type_name {
            "bool" => Form::Bool,
            "int2" => whole(i16::MIN.into(), i16::MAX.into()),
            "int4" => whole(i32::MIN.into(), i32::MAX.into()),
            "int8" => whole(i64::MIN, i64::MAX),
            "oid" => whole(i32::MIN.into(), u32::MAX.into()),
            "numeric" | "float4" | "float8" => Form::Decimal,
            "json" | "jsonb" => Form::Json,
            "uuid" => Form::Uuid,
            "date" => Form::Date,
            "time" => Form::Time { zoned: false },
            "timetz" => Form::Time { zoned: true },
            "timestamp" => Form::Timestamp { zoned: false },
            "timestamptz" => Form::Timestamp { zoned: true },
            _ => Form::Any,
        }
    }

    /// [`Form::named`] for a type of `class`, so that a type a user gave the name of another, an enum
    /// called `date`, is not checked as that one.
    pub fn of(type_name: &str, class: TypeClass) -> Form {
        let form = Form::named(type_name);
        let expected = match form {
            Form::Any => return form,
            Form::Bool => TypeClass::Bool,
            Form::Whole { .. } | Form::Decimal => TypeClass::Number,
            Form::Uuid => TypeClass::Uuid,
            Form::Json => TypeClass::Json,
            Form::Date | Form::Time { .. } | Form::Timestamp { .. } => TypeClass::DateTime,
        };
        if class == expected { form } else { Form::Any }
    }

    /// Whether `text` can be a value, or why the server would refuse it.
    pub fn check(self, text: &str) -> Result<(), Misfit> {
        match self {
            Form::Any => Ok(()),
            Form::Bool => boolean(text).map(|_| ()).ok_or(Misfit::NotABoolean),
            Form::Whole { min, max } => whole(text.trim(), min, max),
            Form::Decimal if is_decimal(text.trim()) => Ok(()),
            Form::Decimal => Err(Misfit::NotANumber),
            Form::Json => json::fault(text).map_or(Ok(()), |fault| {
                let (line, character) = fault.place(text);
                let why = fault.why;
                Err(Misfit::NotJson { line, character, why })
            }),
            Form::Uuid if is_uuid(text) => Ok(()),
            Form::Uuid => Err(Misfit::NotAUuid),
            Form::Date | Form::Timestamp { .. } => date_or_time(text, Misfit::NotADate),
            Form::Time { .. } => date_or_time(text, Misfit::NotATime),
        }
    }

    /// Whether [`Form::now`] has a value.
    pub fn has_now(self) -> bool {
        matches!(self, Form::Date | Form::Time { .. } | Form::Timestamp { .. })
    }

    /// The date or time that `at` is, `None` for a type that holds neither.
    pub fn now(self, at: Moment) -> Option<String> {
        match self {
            Form::Date => Some(at.date()),
            Form::Time { zoned } => Some(at.time(zoned)),
            Form::Timestamp { zoned } => Some(format!("{} {}", at.date(), at.time(zoned))),
            _ => None,
        }
    }
}

/// The boolean a user means with `text`, in the spellings servers read: a word or the start of one.
pub fn boolean(text: &str) -> Option<bool> {
    let word = text.trim().to_ascii_lowercase();
    match word.as_str() {
        "" => None,
        "1" | "on" => Some(true),
        "0" | "of" | "off" => Some(false),
        word if "true".starts_with(word) || "yes".starts_with(word) => Some(true),
        word if "false".starts_with(word) || "no".starts_with(word) => Some(false),
        _ => None,
    }
}

/// A random UUID, version 4, made of 16 `random` bytes.
pub fn uuid_v4(random: [u8; 16]) -> String {
    let bits = u128::from_be_bytes(random);
    let (version, variant) = (0xf_u128 << 76, 0x3_u128 << 62);
    let bits = (bits & !version & !variant) | (0x4_u128 << 76) | (0x2_u128 << 62);
    let hex = format!("{bits:032x}");
    let parts = [&hex[..8], &hex[8..12], &hex[12..16], &hex[16..20], &hex[20..]];
    parts.join("-")
}

fn unsigned(text: &str) -> &str {
    text.strip_prefix(['+', '-']).unwrap_or(text)
}

/// Digits, which newer servers let an underscore separate.
fn is_digits(text: &str) -> bool {
    text.split('_')
        .all(|part| !part.is_empty() && part.bytes().all(|b| b.is_ascii_digit()))
}

/// Whether `text` starts as a hexadecimal, octal or binary number, which only some servers read.
fn has_radix(text: &str) -> bool {
    let bytes = text.as_bytes();
    bytes.len() > 2 && bytes[0] == b'0' && matches!(bytes[1], b'x' | b'X' | b'o' | b'O' | b'b' | b'B')
}

fn whole(text: &str, min: i64, max: i64) -> Result<(), Misfit> {
    let digits = unsigned(text);
    if has_radix(digits) {
        return Ok(());
    }
    if !is_digits(digits) {
        return Err(Misfit::NotWhole);
    }
    let number = text.replace('_', "").parse::<i128>();
    if number.is_ok_and(|n| (i128::from(min)..=i128::from(max)).contains(&n)) {
        Ok(())
    } else {
        Err(Misfit::OutOfRange { min, max })
    }
}

fn is_decimal(text: &str) -> bool {
    let text = unsigned(text);
    let words = ["nan", "inf", "infinity"];
    if has_radix(text) || words.iter().any(|word| text.eq_ignore_ascii_case(word)) {
        return true;
    }
    let (mantissa, exponent) = match text.split_once(['e', 'E']) {
        Some((mantissa, exponent)) => (mantissa, Some(exponent)),
        None => (text, None),
    };
    let (whole, fraction) = mantissa.split_once('.').unwrap_or((mantissa, ""));
    let is_part = |part: &str| part.is_empty() || is_digits(part);
    is_part(whole)
        && is_part(fraction)
        && !(whole.is_empty() && fraction.is_empty())
        && exponent.is_none_or(|exponent| is_digits(unsigned(exponent)))
}

fn is_uuid(text: &str) -> bool {
    let bare = text.strip_prefix('{').and_then(|text| text.strip_suffix('}'));
    let mut digits = 0;
    bare.unwrap_or(text).chars().all(|c| {
        digits += usize::from(c.is_ascii_hexdigit());
        c == '-' || c.is_ascii_hexdigit()
    }) && digits == 32
}

/// Refuses a text without a digit or a word for a date, and a day or a time of day that is written
/// the ISO way and does not exist.
fn date_or_time(text: &str, not: Misfit) -> Result<(), Misfit> {
    let lower = text.trim().to_ascii_lowercase();
    if !lower.bytes().any(|b| b.is_ascii_digit()) {
        let mut words = lower.split(|c: char| !c.is_ascii_alphabetic());
        return if words.any(|word| WORDS.contains(&word)) {
            Ok(())
        } else {
            Err(not)
        };
    }
    if !has_day(&lower) {
        return Err(Misfit::NoSuchDay);
    }
    let mut parts = lower.split(|c: char| c.is_ascii_whitespace() || c == 't');
    if parts.any(|part| !has_time(part)) {
        return Err(Misfit::NoSuchTime);
    }
    Ok(())
}

/// Digits only, `min` to `max` of them, as a number.
fn number(text: &str, min: usize, max: usize) -> Option<i32> {
    let is_number = (min..=max).contains(&text.len()) && text.bytes().all(|b| b.is_ascii_digit());
    text.parse().ok().filter(|_| is_number)
}

/// `false` when `text` starts with a year, a month and a day that do not go together.
fn has_day(text: &str) -> bool {
    let end = text
        .find(|c: char| !c.is_ascii_digit() && c != '-')
        .unwrap_or(text.len());
    let mut fields = text[..end].split('-');
    let day = (fields.next(), fields.next(), fields.next(), fields.next());
    let (Some(year), Some(month), Some(day), None) = day else {
        return true;
    };
    let read = (number(year, 4, 6), number(month, 1, 2), number(day, 1, 2));
    let (Some(year), Some(month), Some(day)) = read else {
        return true;
    };
    let before_christ = text[end..].contains("bc") || text[end..].contains("b.c");
    (1..=days_in(if before_christ { 1 - year } else { year }, month)).contains(&day)
}

/// How many days `month` has, none for a month that does not exist.
fn days_in(year: i32, month: i32) -> i32 {
    let is_leap = year % 4 == 0 && (year % 100 != 0 || year % 400 == 0);
    match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 if is_leap => 29,
        2 => 28,
        _ => 0,
    }
}

/// `false` when `text` starts with hours and minutes a day does not have. With a fraction after the
/// second of two numbers they are minutes and seconds, which are left to the server.
fn has_time(text: &str) -> bool {
    let end = text.find(|c: char| !c.is_ascii_digit() && c != ':' && c != '.');
    let mut fields = text[..end.unwrap_or(text.len())].split(':');
    let (Some(hour), Some(minute)) = (fields.next(), fields.next()) else {
        return true;
    };
    let (Some(hour), Some(minute)) = (number(hour, 1, 2), number(minute, 1, 2)) else {
        return true;
    };
    let second = fields.next().and_then(|second| {
        let whole = second.split_once('.').map_or(second, |(whole, _)| whole);
        number(whole, 1, 2)
    });
    hour <= 24 && minute <= 59 && second.is_none_or(|second| second <= 60)
}

#[cfg(test)]
mod tests {
    use super::*;

    const INT2: Misfit = Misfit::OutOfRange {
        min: -32_768,
        max: 32_767,
    };

    fn assert_fits(type_name: &str, texts: &[&str]) {
        for text in texts {
            assert_eq!(Form::named(type_name).check(text), Ok(()), "{type_name}: {text:?}");
        }
    }

    fn assert_refused(type_name: &str, why: Misfit, texts: &[&str]) {
        for text in texts {
            assert_eq!(Form::named(type_name).check(text), Err(why), "{type_name}: {text:?}");
        }
    }

    #[test]
    fn a_whole_number_has_only_digits_and_fits_its_type() {
        assert_fits("int2", &["0", "-32768", "+32767", " 7 ", "007", "1_000", "0xff"]);
        assert_refused(
            "int2",
            INT2,
            &["32768", "-32769", "99999999999999999999999999999999999999999999"],
        );
        assert_refused(
            "int2",
            Misfit::NotWhole,
            &[
                "", "-", "abc", "1.5", "1,000", "1e3", "12 3", "_1", "1__0", "１２", "NaN",
            ],
        );
        assert_fits("int4", &["2147483647", "-2147483648"]);
        assert_fits("int8", &["9223372036854775807", "-9223372036854775808"]);
        assert!(Form::named("int4").check("2147483648").is_err());
        assert!(Form::named("int8").check("9223372036854775808").is_err());
        assert_fits("oid", &["4294967295", "-1"]);
    }

    #[test]
    fn a_decimal_may_have_a_fraction_and_an_exponent_or_be_no_number_at_all() {
        for type_name in ["numeric", "float4", "float8"] {
            assert_fits(
                type_name,
                &[
                    "0",
                    "-1.50",
                    ".5",
                    "5.",
                    "1e10",
                    "1.5E-7",
                    "+2",
                    " 3 ",
                    "NaN",
                    "infinity",
                    "-Infinity",
                    "inf",
                    "1_000.5",
                    "0x1F",
                ],
            );
            assert_refused(
                type_name,
                Misfit::NotANumber,
                &[
                    "", ".", "-", "e5", "1e", "1e+", "1,5", "1.2.3", "$1", "1 000", "abc", "12a",
                ],
            );
        }
    }

    #[test]
    fn a_type_that_only_shares_its_name_with_another_is_not_checked() {
        assert_eq!(Form::of("date", TypeClass::DateTime), Form::Date);
        assert_eq!(Form::of("int4", TypeClass::Number), Form::named("int4"));
        for type_name in ["date", "time", "uuid", "bool", "numeric", "int4"] {
            for class in [TypeClass::Enum, TypeClass::Other] {
                assert_eq!(Form::of(type_name, class), Form::Any, "{type_name}");
            }
        }
    }

    #[test]
    fn money_and_intervals_are_the_server_s_to_read() {
        for type_name in ["money", "interval", "text", "inet", "mood"] {
            assert_eq!(Form::named(type_name), Form::Any);
            assert_fits(type_name, &["", "$1,000.00", "3 days", "whatever"]);
        }
    }

    #[test]
    fn booleans_are_read_in_the_spellings_a_server_takes() {
        for text in ["t", "TRUE", "tr", "y", "yes", "on", "1", " true "] {
            assert_eq!(boolean(text), Some(true), "{text:?}");
        }
        for text in ["f", "False", "n", "no", "of", "off", "0"] {
            assert_eq!(boolean(text), Some(false), "{text:?}");
        }
        assert_refused("bool", Misfit::NotABoolean, &["", " ", "o", "2", "truex", "null", "ja"]);
    }

    #[test]
    fn a_uuid_is_32_hexadecimal_digits() {
        assert_fits(
            "uuid",
            &[
                "6f1c2f0e-8a57-4f0b-9d55-0d6f3a1f2b3c",
                "6F1C2F0E8A574F0B9D550D6F3A1F2B3C",
                "{6f1c2f0e-8a57-4f0b-9d55-0d6f3a1f2b3c}",
                "6f1c-2f0e-8a57-4f0b-9d55-0d6f-3a1f-2b3c",
            ],
        );
        assert_refused(
            "uuid",
            Misfit::NotAUuid,
            &[
                "",
                "6f1c2f0e",
                "6f1c2f0e-8a57-4f0b-9d55-0d6f3a1f2b3",
                "6f1c2f0e-8a57-4f0b-9d55-0d6f3a1f2b3cc",
                "6f1c2f0e-8a57-4f0b-9d55-0d6f3a1f2b3g",
                "6f1c2f0e-8a57-4f0b-9d55-0d6f3a1f2b3c\n",
            ],
        );
    }

    #[test]
    fn a_day_the_calendar_does_not_have_is_refused() {
        for type_name in ["date", "timestamp", "timestamptz"] {
            assert_fits(
                type_name,
                &[
                    "2026-12-31",
                    "2024-02-29",
                    "2000-02-29",
                    "2026-1-5",
                    "0001-02-29 BC",
                    "10000-01-01",
                ],
            );
            assert_refused(
                type_name,
                Misfit::NoSuchDay,
                &[
                    "2026-02-29",
                    "1900-02-29",
                    "2026-02-30 10:00",
                    "2026-13-01",
                    "2026-00-10",
                    "2026-04-31T10:00",
                    "2026-06-00",
                    "0004-02-29 BC",
                ],
            );
        }
    }

    #[test]
    fn a_time_a_day_does_not_have_is_refused() {
        for type_name in ["time", "timetz", "timestamp", "timestamptz"] {
            assert_fits(
                type_name,
                &[
                    "10:00",
                    "23:59:60",
                    "24:00",
                    "1:05:09.123456",
                    "10:00:00+05:30",
                    "10:00:00-08",
                    "45:30.5",
                ],
            );
            assert_refused(
                type_name,
                Misfit::NoSuchTime,
                &["25:00", "10:60", "10:00:61", "10:99:00.5+02"],
            );
        }
        assert_fits(
            "timestamptz",
            &[
                "2026-07-01 12:00:00+02",
                "2026-07-01T12:00:00Z",
                "2026-07-01 12:00 America/New_York",
            ],
        );
        assert_refused(
            "timestamptz",
            Misfit::NoSuchTime,
            &["2026-07-01 25:00:00+02", "2026-07-01T10:75Z"],
        );
    }

    #[test]
    fn words_and_other_spellings_of_a_date_are_the_server_s_to_read() {
        for type_name in ["date", "timestamp", "timestamptz"] {
            assert_fits(
                type_name,
                &[
                    "infinity",
                    "-Infinity",
                    "epoch",
                    "now",
                    "today",
                    "tomorrow allballs",
                    "44-03-15 BC",
                    "Jan 8 1999",
                    "January 8, 99 BC",
                    "8/1/1999",
                    "31.12.2026",
                    "19990108",
                    "1999.008",
                    "J2451187",
                ],
            );
            assert_refused(type_name, Misfit::NotADate, &["", "soon", "january", "NULL", "-"]);
        }
        assert_fits("time", &["now", "allballs", "040506", "04:05 PM"]);
        assert_refused("time", Misfit::NotATime, &["noon-ish", ""]);
    }

    #[test]
    fn now_is_written_as_the_type_holds_it() {
        let at = Moment {
            year: 2026,
            month: 7,
            day: 4,
            hour: 9,
            minute: 5,
            second: 3,
            offset: 7_200,
        };
        let now = |type_name: &str, at| Form::named(type_name).now(at);
        assert_eq!(now("date", at).as_deref(), Some("2026-07-04"));
        assert_eq!(now("time", at).as_deref(), Some("09:05:03"));
        assert_eq!(now("timetz", at).as_deref(), Some("09:05:03+02:00"));
        assert_eq!(now("timestamp", at).as_deref(), Some("2026-07-04 09:05:03"));
        let west = Moment { offset: -12_600, ..at };
        assert_eq!(now("timestamptz", west).as_deref(), Some("2026-07-04 09:05:03-03:30"));
        for type_name in ["bool", "int4", "uuid", "interval", "text"] {
            assert_eq!(now(type_name, at), None);
            assert!(!Form::named(type_name).has_now());
        }
        for type_name in ["date", "time", "timetz", "timestamp", "timestamptz"] {
            let form = Form::named(type_name);
            assert!(form.has_now());
            assert_eq!(form.now(at).map(|now| form.check(&now)), Some(Ok(())));
        }
    }

    #[test]
    fn a_random_uuid_says_its_version_and_variant() {
        assert_eq!(uuid_v4([0; 16]), "00000000-0000-4000-8000-000000000000");
        assert_eq!(uuid_v4([0xff; 16]), "ffffffff-ffff-4fff-bfff-ffffffffffff");
        assert_eq!(Form::Uuid.check(&uuid_v4([0x5a; 16])), Ok(()));
    }
}
