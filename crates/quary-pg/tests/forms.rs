//! Whatever [`Form`] refuses before an edit is staged, a real server refuses too. Ignored by default and
//! skipped when the fixture server is absent: `docker compose up -d --wait && cargo test -p quary-pg --
//! --ignored`.

use quary_core::dialect::Dialect;
use quary_core::driver::{Driver, Event, RunOptions, Session};
use quary_core::form::Form;
use quary_core::type_class::TypeClass;
use quary_pg::PgDriver;

const TYPES: [&str; 16] = [
    "json",
    "jsonb",
    "bool",
    "int2",
    "int4",
    "int8",
    "oid",
    "numeric",
    "float4",
    "float8",
    "uuid",
    "date",
    "time",
    "timetz",
    "timestamp",
    "timestamptz",
];

/// Texts that are a value of some of the types, near one, or of none.
const TEXTS: &[&str] = &[
    "",
    " ",
    "-",
    ".",
    "0",
    "1",
    "2",
    "-1",
    "+7",
    " 7 ",
    "32768",
    "-32769",
    "2147483648",
    "4294967296",
    "9223372036854775808",
    "1.5",
    ".5",
    "5.",
    "1e3",
    "1e",
    "e5",
    "1,000",
    "1_000",
    "_1",
    "1__0",
    "0xff",
    "0x",
    "1.2.3",
    "NaN",
    "inf",
    "-Infinity",
    "abc",
    "t",
    "TRUE",
    "o",
    "of",
    "off",
    "yes",
    "truex",
    "null",
    "6f1c2f0e-8a57-4f0b-9d55-0d6f3a1f2b3c",
    "{6F1C2F0E8A574F0B9D550D6F3A1F2B3C}",
    "6f1c-2f0e-8a57-4f0b-9d55-0d6f-3a1f-2b3c",
    "6f1c2f0e-8a57-4f0b-9d55-0d6f3a1f2b3",
    "6f1c2f0e-8a57-4f0b-9d55-0d6f3a1f2b3g",
    "2026-12-31",
    "2024-02-29",
    "2026-02-29",
    "1900-02-29",
    "2026-13-01",
    "2026-00-10",
    "2026-1-5",
    "0001-02-29 BC",
    "0004-02-29 BC",
    "10000-01-01",
    "January 8, 99 BC",
    "31.12.2026",
    "19990108",
    "1999.008",
    "J2451187",
    "now",
    "epoch",
    "tomorrow allballs",
    "soon",
    "january",
    "10:00",
    "24:00",
    "25:00",
    "10:60",
    "23:59:60",
    "10:00:61",
    "45:30.5",
    "04:05 PM",
    "040506",
    "10:00:00+05:30",
    "2026-07-01 12:00:00+02",
    "2026-07-01T12:00:00Z",
    "2026-07-01T10:75Z",
    "2026-07-01 25:00:00+02",
    "2026-07-01 12:00 America/New_York",
    "{}",
    "[1, 2]",
    "[1 2]",
    "[1,]",
    "[1",
    "{a: 1}",
    "{'a': 1}",
    "{\"a\" 1}",
    "{\"a\": 1,}",
    "{\"a\": 1} 2",
    "True",
    "01",
    "-",
    "\"open",
    "\"\\x\"",
    "\"\\u12g4\"",
    "\"a\nb\"",
    "\u{a0}1",
];

/// The class the driver gives a column of the type `ty`.
fn class_of(session: &mut dyn Session, ty: &str) -> TypeClass {
    let mut class = None;
    let read = session.run(
        &format!("SELECT CAST(NULL AS {ty})"),
        &RunOptions::default(),
        &mut |event| {
            if let Event::Begin(columns) = event {
                class = columns.first().map(|column| column.class);
            }
        },
    );
    read.expect("the server has the type");
    class.expect("the query has a column")
}

#[test]
#[ignore = "needs a Postgres server"]
fn the_server_refuses_whatever_is_refused_before_it() {
    let Some(mut session) = quary_testkit::pg() else { return };
    let dialect = PgDriver.dialect();
    let mut refused = 0;
    for ty in TYPES {
        let form = dialect.form(ty, class_of(session.as_mut(), ty));
        assert_ne!(form, Form::Any, "{ty} is checked");
        for text in TEXTS.iter().filter(|text| form.check(text).is_err()) {
            let literal = dialect.literal(Some(text), TypeClass::Text);
            let sql = format!("SELECT CAST({literal} AS {ty})");
            let read = session.run(&sql, &RunOptions::default(), &mut |_| {});
            assert!(read.is_err(), "the server reads {text:?} as a {ty}");
            refused += 1;
        }
    }
    assert!(refused > 200, "only {refused} texts were refused");
}
