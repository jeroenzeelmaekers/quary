//! Rows written as text: tab-separated, CSV, JSON, a Markdown table, `INSERT` statements or an
//! `IN (…)` list. A [`Writer`] takes one row at a time and appends to a buffer its caller may
//! empty whenever it likes, so a file of any size is written in flat memory.

use std::collections::HashSet;

use serde::de::IgnoredAny;

use crate::dialect::{Dialect, bool_value, is_plain_number};
use crate::display::CellValue;
use crate::grid::{Column, Snapshot};
use crate::object::ObjectRef;
use crate::type_class::TypeClass;

/// The rows one `INSERT` statement holds unless its caller says otherwise.
pub const INSERT_BATCH: usize = 500;

#[derive(Clone, Debug, PartialEq)]
pub enum Format {
    Delimited(Delimited),
    Json(Json),
    Markdown(Markdown),
    Insert(Insert),
    /// `(1, 2, 3)`, or `((1, 'a'), (2, 'b'))` for several columns. `NULL`s of a single column
    /// are left out, since `IN` never matches one and `NOT IN` matches nothing beside one.
    InList,
}

/// Values between delimiters, one row per line, quoted as RFC 4180 has it when they need it.
#[derive(Clone, Debug, PartialEq)]
pub struct Delimited {
    pub delimiter: char,
    pub headers: bool,
    /// What `NULL` is written as.
    pub null: String,
    /// Whether a value spelled like [`Delimited::null`] is quoted, to tell the two apart.
    pub quote_null_text: bool,
}

impl Delimited {
    /// Comma-separated: `NULL` is empty and an empty string is `""`.
    pub fn csv(headers: bool) -> Delimited {
        Delimited {
            delimiter: ',',
            headers,
            null: String::new(),
            quote_null_text: true,
        }
    }

    /// Tab-separated, as spreadsheets paste it: `NULL` and an empty string are both empty.
    pub fn tsv(headers: bool) -> Delimited {
        Delimited {
            delimiter: '\t',
            headers,
            null: String::new(),
            quote_null_text: false,
        }
    }

    /// Tab-separated as Quary pastes it again: `NULL` is empty and an empty string is `""`. Read by
    /// [`Block::from_cells`](crate::pasted::Block::from_cells).
    pub fn cells() -> Delimited {
        Delimited {
            quote_null_text: true,
            ..Delimited::tsv(false)
        }
    }

    fn write(&self, value: Option<&str>, out: &mut String) {
        let Some(value) = value else {
            out.push_str(&self.null);
            return;
        };
        let quote_inside = value.starts_with('"') || (self.delimiter != '\t' && value.contains('"'));
        if quote_inside || value.contains([self.delimiter, '\n', '\r']) || (self.quote_null_text && value == self.null)
        {
            out.push('"');
            out.push_str(&value.replace('"', "\"\""));
            out.push('"');
        } else {
            out.push_str(value);
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum JsonShape {
    /// One array holding every row.
    Array,
    /// One row per line, each a document of its own.
    Lines,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Json {
    pub shape: JsonShape,
    /// Rows are objects keyed by column name with headers, and arrays of values without.
    pub headers: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Markdown {
    /// The header row holds the column names, or nothing, since a Markdown table cannot do
    /// without one.
    pub headers: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Insert {
    pub table: ObjectRef,
    /// Whether the statement names the columns it fills.
    pub headers: bool,
    /// The most rows one statement holds.
    pub batch: usize,
}

/// Writes rows of `columns` in one [`Format`]: [`Writer::start`], [`Writer::row`] for each, then
/// [`Writer::finish`], each appending to the buffer given.
pub struct Writer<'a> {
    format: &'a Format,
    columns: &'a [Column],
    dialect: &'a dyn Dialect,
    keys: Vec<String>,
    insert: String,
    lines: usize,
    /// How many rows the `INSERT` being written has, and which columns it leaves to their default
    /// without naming them.
    in_statement: usize,
    left_out: Vec<usize>,
}

impl<'a> Writer<'a> {
    pub fn new(format: &'a Format, columns: &'a [Column], dialect: &'a dyn Dialect) -> Writer<'a> {
        let keys = match format {
            Format::Json(json) if json.headers => json_keys(columns),
            _ => Vec::new(),
        };
        let insert = match format {
            Format::Insert(insert) if insert.headers => insert_head(insert, columns, dialect),
            Format::Insert(insert) => format!("INSERT INTO {} VALUES", dialect.qualified(&insert.table)),
            _ => String::new(),
        };
        Writer {
            format,
            columns,
            dialect,
            keys,
            insert,
            lines: 0,
            in_statement: 0,
            left_out: Vec::new(),
        }
    }

    /// What comes before the first row: the header, or the start of an array.
    pub fn start(&mut self, out: &mut String) {
        match self.format {
            Format::Delimited(delimited) if delimited.headers => {
                self.lines += 1;
                for (i, column) in self.columns.iter().enumerate() {
                    if i > 0 {
                        out.push(delimited.delimiter);
                    }
                    delimited.write(Some(&column.name), out);
                }
            }
            Format::Json(json) if json.shape == JsonShape::Array => out.push('['),
            Format::Markdown(markdown) => {
                out.push('|');
                for column in self.columns {
                    out.push(' ');
                    if markdown.headers {
                        out.push_str(&markdown_cell(&column.name));
                    }
                    out.push_str(" |");
                }
                out.push_str("\n|");
                for column in self.columns {
                    out.push_str(if column.is_numeric() { " ---: |" } else { " --- |" });
                }
            }
            _ => {}
        }
    }

    /// One row, a value for each column. Only an `INSERT` writes a default as one; the other formats
    /// have no word for it and write what they do for `NULL`.
    pub fn row<'v, V: Into<CellValue<'v>>>(&mut self, values: impl Iterator<Item = V>, out: &mut String) {
        let values = self
            .columns
            .iter()
            .zip(values.map(|value| -> CellValue<'v> { value.into() }));
        match self.format {
            Format::Delimited(delimited) => {
                if self.lines > 0 {
                    out.push('\n');
                }
                for (i, (_, value)) in values.enumerate() {
                    if i > 0 {
                        out.push(delimited.delimiter);
                    }
                    delimited.write(value.text(), out);
                }
            }
            Format::Json(json) => {
                out.push_str(match (json.shape, self.lines) {
                    (JsonShape::Array, 0) => "\n  ",
                    (JsonShape::Array, _) => ",\n  ",
                    (JsonShape::Lines, 0) => "",
                    (JsonShape::Lines, _) => "\n",
                });
                out.push(if json.headers { '{' } else { '[' });
                for (i, (column, value)) in values.enumerate() {
                    if i > 0 {
                        out.push_str(", ");
                    }
                    if let Some(key) = self.keys.get(i) {
                        out.push_str(key);
                        out.push_str(": ");
                    }
                    out.push_str(&json_value(value.text(), column.class));
                }
                out.push(if json.headers { '}' } else { ']' });
            }
            Format::Markdown(_) => {
                out.push_str("\n|");
                for (_, value) in values {
                    out.push(' ');
                    out.push_str(&value.text().map_or_else(|| "NULL".to_owned(), markdown_cell));
                    out.push_str(" |");
                }
            }
            Format::Insert(insert) => {
                let mut written = Vec::with_capacity(self.columns.len());
                let mut left_out = Vec::new();
                for (i, (column, value)) in values.enumerate() {
                    match (value, self.dialect.default_value()) {
                        (CellValue::Default, Some(word)) => written.push(word.to_owned()),
                        (CellValue::Default, None) => left_out.push(i),
                        _ => written.push(self.dialect.literal(value.text(), column.class)),
                    }
                }
                self.insert_row(insert, written, left_out, out);
            }
            Format::InList => {
                let mut values = values.peekable();
                if self.columns.len() == 1 && !matches!(values.peek(), Some((_, CellValue::Text(_)))) {
                    return;
                }
                out.push_str(if self.lines == 0 { "(" } else { ", " });
                let literals = values.map(|(column, value)| self.dialect.literal(value.text(), column.class));
                if self.columns.len() == 1 {
                    out.extend(literals);
                } else {
                    tuple(literals, out);
                }
            }
        }
        self.lines += 1;
    }

    /// Adds a row to the `INSERT` being written, or starts another when that is full or names other
    /// columns.
    fn insert_row(&mut self, insert: &Insert, values: Vec<String>, left_out: Vec<usize>, out: &mut String) {
        let is_empty = values.is_empty();
        let follows =
            !is_empty && self.in_statement > 0 && self.in_statement < insert.batch.max(1) && left_out == self.left_out;
        if follows {
            out.push(',');
        } else {
            if self.lines > 0 {
                out.push_str(";\n");
            }
            self.in_statement = 0;
            if is_empty {
                let table = self.dialect.qualified(&insert.table);
                out.push_str(&self.dialect.insert_defaults(&table));
            } else if left_out.is_empty() {
                out.push_str(&self.insert);
            } else {
                let named = self.columns.iter().enumerate().filter(|(i, _)| !left_out.contains(i));
                out.push_str(&insert_head(insert, named.map(|(_, column)| column), self.dialect));
            }
        }
        if !is_empty {
            self.in_statement += 1;
            out.push_str("\n  ");
            tuple(values.into_iter(), out);
        }
        self.left_out = left_out;
    }

    /// What comes after the last row. No format ends in a line break.
    pub fn finish(&mut self, out: &mut String) {
        match self.format {
            Format::Json(json) if json.shape == JsonShape::Array => {
                out.push_str(if self.lines > 0 { "\n]" } else { "]" });
            }
            Format::Insert(_) if self.lines > 0 => out.push(';'),
            Format::InList => out.push_str(if self.lines > 0 { ")" } else { "(NULL)" }),
            _ => {}
        }
    }
}

/// All of `rows` in `format`.
pub fn write(format: &Format, rows: &Snapshot, dialect: &dyn Dialect) -> String {
    let mut out = String::new();
    let mut writer = Writer::new(format, &rows.columns, dialect);
    writer.start(&mut out);
    for row in rows.cells() {
        writer.row(row, &mut out);
    }
    writer.finish(&mut out);
    out
}

fn tuple(values: impl Iterator<Item = String>, out: &mut String) {
    out.push('(');
    for (i, value) in values.enumerate() {
        if i > 0 {
            out.push_str(", ");
        }
        out.push_str(&value);
    }
    out.push(')');
}

fn insert_head<'c>(insert: &Insert, columns: impl IntoIterator<Item = &'c Column>, dialect: &dyn Dialect) -> String {
    let table = dialect.qualified(&insert.table);
    let names: Vec<String> = columns.into_iter().map(|c| dialect.quote_ident(&c.name)).collect();
    format!("INSERT INTO {table} ({}) VALUES", names.join(", "))
}

fn markdown_cell(value: &str) -> String {
    value
        .replace('\\', "\\\\")
        .replace('|', "\\|")
        .replace("\r\n", "<br>")
        .replace(['\n', '\r'], "<br>")
}

/// The column names as JSON strings. A name a column before it has gets a number, since an
/// object cannot hold a key twice.
fn json_keys(columns: &[Column]) -> Vec<String> {
    let mut taken = HashSet::new();
    let mut keys = Vec::with_capacity(columns.len());
    for column in columns {
        let mut name = column.name.clone();
        let mut n = 2;
        while !taken.insert(name.clone()) {
            name = format!("{}_{n}", column.name);
            n += 1;
        }
        keys.push(json_string(&name));
    }
    keys
}

fn json_string(value: &str) -> String {
    serde_json::Value::from(value).to_string()
}

/// Numbers, booleans and JSON as themselves when JSON can hold them, and all else as a string.
fn json_value(value: Option<&str>, class: TypeClass) -> String {
    let Some(value) = value else {
        return "null".to_owned();
    };
    match class {
        TypeClass::Number if is_json_number(value) => value.to_owned(),
        TypeClass::Bool => match bool_value(value) {
            Some(value) => value.to_string(),
            None => json_string(value),
        },
        TypeClass::Json if serde_json::from_str::<IgnoredAny>(value).is_ok() => {
            value.replace("\r\n", " ").replace(['\n', '\r'], " ")
        }
        _ => json_string(value),
    }
}

fn is_json_number(value: &str) -> bool {
    let digits = value.strip_prefix('-').unwrap_or(value).as_bytes();
    let leading_zero = matches!(digits, [b'0', next, ..] if next.is_ascii_digit());
    is_plain_number(value) && !leading_zero
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dialect::AnsiDialect;
    use crate::grid::{Grid, Ordinal, Row};
    use crate::selection::Area;

    fn snapshot(columns: &[(&str, TypeClass)], rows: &[&[Option<&str>]]) -> Snapshot {
        let mut grid = Grid::default();
        let columns: Vec<Column> = columns
            .iter()
            .enumerate()
            .map(|(i, (name, class))| Column::new(i, name, "", *class))
            .collect();
        let width = columns.len();
        grid.begin(columns);
        grid.push(
            rows.iter()
                .map(|row| row.iter().map(|v| v.map(Box::from)).collect::<Row>())
                .collect(),
        );
        grid.snapshot(&Area {
            rows: 0..rows.len(),
            columns: 0..width,
        })
    }

    /// NULLs, quotes, delimiters, line breaks, unicode, binary and every class with a spelling
    /// of its own.
    fn awkward() -> Snapshot {
        snapshot(
            &[
                ("id", TypeClass::Number),
                ("say \"hi\"", TypeClass::Text),
                ("ok", TypeClass::Bool),
                ("doc", TypeClass::Json),
                ("raw", TypeClass::Binary),
            ],
            &[
                &[
                    Some("1"),
                    Some("it's \"quoted\", ok"),
                    Some("t"),
                    Some("{\"a\": [1,\n 2]}"),
                    Some("\\x00ff"),
                ],
                &[Some("-2.50"), Some("two\nlines\tand | pipe"), Some("f"), None, None],
                &[None, Some("naïve 日本 🦀"), None, Some("not json"), Some("")],
            ],
        )
    }

    #[test]
    fn copied_cells_read_back_as_they_were() {
        use crate::pasted::{Block, Pasted};

        let mut copied = awkward();
        copied.set(0, 1, Some("".into()));
        copied.set(0, 0, None);
        let text = write(&Format::Delimited(Delimited::cells()), &copied, &AnsiDialect);
        let read = Block::from_cells(&text).expect("the cells read back");
        let cell = |value: Option<&str>| value.map_or(Pasted::Null, |text| Pasted::Text(text.into()));
        let rows: Vec<Vec<Pasted>> = copied.rows().map(|row| row.map(cell).collect()).collect();
        assert_eq!(read.rows(), rows);
    }

    fn json(shape: JsonShape, headers: bool) -> Format {
        Format::Json(Json { shape, headers })
    }

    /// A database without `DEFAULT` in a list of values.
    struct Wordless;

    impl Dialect for Wordless {
        fn default_value(&self) -> Option<&'static str> {
            None
        }

        fn quote_ident(&self, name: &str) -> String {
            AnsiDialect.quote_ident(name)
        }

        fn literal(&self, value: Option<&str>, class: TypeClass) -> String {
            AnsiDialect.literal(value, class)
        }

        fn limit_offset(&self, limit: u64, offset: u64) -> String {
            AnsiDialect.limit_offset(limit, offset)
        }

        fn placeholder(&self, position: usize) -> String {
            AnsiDialect.placeholder(position)
        }

        fn as_text(&self, expr: &str, class: TypeClass) -> String {
            AnsiDialect.as_text(expr, class)
        }

        fn comparable(&self, expr: &str, class: TypeClass, type_name: &str) -> String {
            AnsiDialect.comparable(expr, class, type_name)
        }

        fn like_ignoring_case(&self, text: &str, pattern: &str) -> String {
            AnsiDialect.like_ignoring_case(text, pattern)
        }
    }

    fn insert(headers: bool, batch: usize) -> Format {
        Format::Insert(Insert {
            table: ObjectRef::new(Some("public"), "notes"),
            headers,
            batch,
        })
    }

    fn written(format: &Format, rows: &Snapshot) -> String {
        write(format, rows, &AnsiDialect)
    }

    #[test]
    fn tab_separated_quotes_only_what_would_break_a_paste() {
        assert_eq!(
            written(&Format::Delimited(Delimited::tsv(false)), &awkward()),
            "1\tit's \"quoted\", ok\tt\t\"{\"\"a\"\": [1,\n 2]}\"\t\\x00ff\n\
             -2.50\t\"two\nlines\tand | pipe\"\tf\t\t\n\
             \tnaïve 日本 🦀\t\tnot json\t"
        );
    }

    #[test]
    fn csv_tells_an_empty_string_from_null_and_quotes_its_headers() {
        assert_eq!(
            written(&Format::Delimited(Delimited::csv(true)), &awkward()),
            "id,\"say \"\"hi\"\"\",ok,doc,raw\n\
             1,\"it's \"\"quoted\"\", ok\",t,\"{\"\"a\"\": [1,\n 2]}\",\\x00ff\n\
             -2.50,\"two\nlines\tand | pipe\",f,,\n\
             ,naïve 日本 🦀,,not json,\"\""
        );
    }

    #[test]
    fn a_null_text_of_its_own_is_quoted_when_a_value_reads_the_same() {
        let rows = snapshot(&[("v", TypeClass::Text)], &[&[None], &[Some("NULL")], &[Some("")]]);
        let format = Format::Delimited(Delimited {
            null: "NULL".into(),
            delimiter: ';',
            ..Delimited::csv(false)
        });
        assert_eq!(written(&format, &rows), "NULL\n\"NULL\"\n");
    }

    #[test]
    fn json_rows_keep_numbers_booleans_and_documents_as_themselves() {
        assert_eq!(
            written(&json(JsonShape::Array, true), &awkward()),
            r#"[
  {"id": 1, "say \"hi\"": "it's \"quoted\", ok", "ok": true, "doc": {"a": [1,  2]}, "raw": "\\x00ff"},
  {"id": -2.50, "say \"hi\"": "two\nlines\tand | pipe", "ok": false, "doc": null, "raw": null},
  {"id": null, "say \"hi\"": "naïve 日本 🦀", "ok": null, "doc": "not json", "raw": ""}
]"#
        );
    }

    #[test]
    fn json_is_valid_in_every_shape() {
        let rows = awkward();
        for headers in [true, false] {
            let array: serde_json::Value =
                serde_json::from_str(&written(&json(JsonShape::Array, headers), &rows)).expect("an array of rows");
            assert_eq!(array.as_array().map(Vec::len), Some(3));
            let lines = written(&json(JsonShape::Lines, headers), &rows);
            assert_eq!(lines.lines().count(), 3);
            for (i, line) in lines.lines().enumerate() {
                let row: serde_json::Value = serde_json::from_str(line).expect("each line is a document");
                assert_eq!(row, array[i]);
            }
        }
    }

    #[test]
    fn json_writes_numbers_it_cannot_hold_as_strings() {
        for (value, json) in [
            ("007", "\"007\""),
            ("0", "0"),
            ("-0.5", "-0.5"),
            ("1e10", "1e10"),
            ("NaN", "\"NaN\""),
            ("Infinity", "\"Infinity\""),
            ("12345678901234567890.123456789", "12345678901234567890.123456789"),
        ] {
            assert_eq!(json_value(Some(value), TypeClass::Number), json);
        }
    }

    #[test]
    fn json_numbers_the_columns_that_share_a_name() {
        let columns = [("id", TypeClass::Number); 3];
        let rows = snapshot(&columns, &[&[Some("1"), Some("2"), Some("3")]]);
        assert_eq!(
            written(&json(JsonShape::Lines, true), &rows),
            r#"{"id": 1, "id_2": 2, "id_3": 3}"#
        );
    }

    #[test]
    fn markdown_escapes_pipes_and_breaks_and_aligns_numbers() {
        assert_eq!(
            written(&Format::Markdown(Markdown { headers: true }), &awkward()),
            "| id | say \"hi\" | ok | doc | raw |\n\
             | ---: | --- | --- | --- | --- |\n\
             | 1 | it's \"quoted\", ok | t | {\"a\": [1,<br> 2]} | \\\\x00ff |\n\
             | -2.50 | two<br>lines\tand \\| pipe | f | NULL | NULL |\n\
             | NULL | naïve 日本 🦀 | NULL | not json |  |"
        );
        let blank = written(&Format::Markdown(Markdown { headers: false }), &awkward());
        assert!(blank.starts_with("|  |  |  |  |  |\n| ---: |"));
    }

    #[test]
    fn inserts_write_literals_through_the_dialect_in_batches() {
        assert_eq!(
            written(&insert(true, 2), &awkward()),
            r#"INSERT INTO "public"."notes" ("id", "say ""hi""", "ok", "doc", "raw") VALUES
  (1, 'it''s "quoted", ok', TRUE, '{"a": [1,
 2]}', '\x00ff'),
  (-2.50, 'two
lines	and | pipe', FALSE, NULL, NULL);
INSERT INTO "public"."notes" ("id", "say ""hi""", "ok", "doc", "raw") VALUES
  (NULL, 'naïve 日本 🦀', NULL, 'not json', '');"#
        );
        let bare = written(&insert(false, INSERT_BATCH), &awkward());
        assert!(bare.starts_with("INSERT INTO \"public\".\"notes\" VALUES\n  (1, "));
        assert_eq!(bare.matches("INSERT").count(), 1);
    }

    #[test]
    fn an_in_list_leaves_out_the_nulls_of_one_column() {
        let one = snapshot(
            &[("name", TypeClass::Text)],
            &[&[None], &[Some("o'neil")], &[None], &[Some("ada")]],
        );
        assert_eq!(written(&Format::InList, &one), "('o''neil', 'ada')");
        let nulls = snapshot(&[("name", TypeClass::Text)], &[&[None]]);
        assert_eq!(written(&Format::InList, &nulls), "(NULL)");
        let two = snapshot(
            &[("id", TypeClass::Number), ("name", TypeClass::Text)],
            &[&[Some("1"), Some("ada")], &[Some("2"), None]],
        );
        assert_eq!(written(&Format::InList, &two), "((1, 'ada'), (2, NULL))");
    }

    #[test]
    fn only_an_insert_has_a_word_for_a_default() {
        let mut rows = snapshot(
            &[("id", TypeClass::Number), ("name", TypeClass::Text)],
            &[&[None, Some("ada")], &[Some("2"), None]],
        );
        rows.set_default(0, Ordinal::in_row(0));
        assert!(written(&insert(true, 10), &rows).ends_with("VALUES\n  (DEFAULT, 'ada'),\n  (2, NULL);"));
        assert_eq!(written(&Format::InList, &rows), "((NULL, 'ada'), (2, NULL))");
        assert_eq!(written(&Format::Delimited(Delimited::csv(false)), &rows), ",ada\n2,");
        rows.set(0, Ordinal::in_row(0), Some("1".into()));
        assert!(written(&insert(true, 10), &rows).contains("(1, 'ada')"));
    }

    #[test]
    fn an_insert_leaves_a_default_out_when_the_database_has_no_word_for_it() {
        let mut rows = snapshot(
            &[("id", TypeClass::Number), ("name", TypeClass::Text)],
            &[
                &[None, Some("ada")],
                &[None, Some("alan")],
                &[Some("3"), None],
                &[None, None],
                &[None, None],
            ],
        );
        for (row, column) in [(0, 0), (1, 0), (3, 0), (3, 1), (4, 0), (4, 1)] {
            rows.set_default(row, Ordinal::in_row(column));
        }
        let expected = r#"INSERT INTO "public"."notes" ("name") VALUES
  ('ada'),
  ('alan');
INSERT INTO "public"."notes" VALUES
  (3, NULL);
INSERT INTO "public"."notes" DEFAULT VALUES;
INSERT INTO "public"."notes" DEFAULT VALUES;"#;
        assert_eq!(write(&insert(false, 10), &rows, &Wordless), expected);
    }

    #[test]
    fn no_rows_still_make_a_document() {
        let none = snapshot(&[("id", TypeClass::Number)], &[]);
        assert_eq!(written(&json(JsonShape::Array, true), &none), "[]");
        assert_eq!(written(&insert(true, 10), &none), "");
        assert_eq!(written(&Format::Delimited(Delimited::csv(true)), &none), "id");
        assert_eq!(written(&Format::InList, &none), "(NULL)");
    }

    #[test]
    fn a_writer_appends_each_row_to_a_buffer_its_caller_may_empty() {
        let rows = awkward();
        let format = Format::Delimited(Delimited::csv(true));
        let mut writer = Writer::new(&format, &rows.columns, &AnsiDialect);
        let (mut file, mut buffer) = (String::new(), String::new());
        writer.start(&mut buffer);
        for row in rows.rows() {
            writer.row(row, &mut buffer);
            file.push_str(&buffer);
            buffer.clear();
        }
        writer.finish(&mut buffer);
        file.push_str(&buffer);
        assert_eq!(file, written(&format, &rows));
    }

    #[test]
    fn a_hundred_thousand_rows_are_written_whole() {
        let values: Vec<String> = (0..100_000).map(|n| n.to_string()).collect();
        let rows: Vec<[Option<&str>; 2]> = values.iter().map(|v| [Some(v.as_str()), None]).collect();
        let rows: Vec<&[Option<&str>]> = rows.iter().map(|r| r.as_slice()).collect();
        let snapshot = snapshot(&[("id", TypeClass::Number), ("note", TypeClass::Text)], &rows);
        let text = written(&Format::Delimited(Delimited::tsv(false)), &snapshot);
        assert_eq!(text.lines().count(), 100_000);
        assert!(text.ends_with("\n99999\t"));
    }
}
