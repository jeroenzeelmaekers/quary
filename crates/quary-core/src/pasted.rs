//! Text from the clipboard read as a block of cells: what Quary copied itself, in
//! [`Delimited::cells`](crate::row_format::Delimited::cells), or tab- or comma-separated text from
//! another program.

use std::fmt;

use crate::grid::thousands;

/// The most cells one paste holds. More are for an import, which reads a file in the background.
pub const MAX_CELLS: usize = 100_000;
/// The most bytes of text one paste holds.
pub const MAX_BYTES: usize = 8 << 20;

/// What some programs start a text with, which is no part of its first value.
const BYTE_ORDER_MARK: char = '\u{feff}';

/// A pasted cell.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Pasted {
    /// `NULL`, as Quary copied it.
    Null,
    /// A cell another program left empty, which does not say whether it is empty text.
    Blank,
    /// A text as it was copied, which is only empty when Quary copied empty text.
    Text(Box<str>),
}

/// Rows of cells that are all as wide.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Block {
    rows: Vec<Vec<Pasted>>,
}

/// Why a text is no block of cells.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PasteError {
    /// There is no text.
    Nothing,
    TooLarge,
    /// A single value in every selected cell would be more than one paste takes.
    FillsTooMuch,
    /// The quote that opens on this line, counted from 1, never closes.
    Unclosed {
        line: usize,
    },
    /// Text follows the closing quote on this line, counted from 1.
    AfterQuote {
        line: usize,
    },
    /// The row `row`, counted from 1, is not as wide as the first.
    Ragged {
        row: usize,
        cells: usize,
        first: usize,
    },
}

fn limits() -> String {
    let cells = thousands(MAX_CELLS as u64);
    format!("the {cells} cells or {} MB one paste takes", MAX_BYTES >> 20)
}

impl fmt::Display for PasteError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match *self {
            PasteError::Nothing => f.write_str("There is no text on the clipboard to paste"),
            PasteError::TooLarge => write!(f, "The clipboard holds more than {}", limits()),
            PasteError::FillsTooMuch => write!(f, "One value in all the selected cells is more than {}", limits()),
            PasteError::Unclosed { line } => {
                write!(f, "The quote opened on line {line} of the pasted text never closes")
            }
            PasteError::AfterQuote { line } => {
                write!(f, "Text follows a closing quote on line {line} of the pasted text")
            }
            PasteError::Ragged { row, cells, first } => {
                let s = if cells == 1 { "" } else { "s" };
                write!(
                    f,
                    "Row {row} of the pasted text has {cells} value{s}, and the first row has {first}"
                )
            }
        }
    }
}

impl std::error::Error for PasteError {}

/// A text of another program, as far as it says what its cells are.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Reading {
    Block(Block),
    /// Lines without a tab that hold commas. A column of values such as `1,5` or `Smith, John` looks
    /// the same as CSV.
    Commas {
        /// One column, with every line a value.
        lines: Block,
        /// The columns between the commas, or what is wrong with them as CSV.
        csv: Result<Block, PasteError>,
    },
}

impl Reading {
    /// Reads `text`, which `is_table` says came with a table, as a spreadsheet copies its cells: tabs
    /// tell those apart then, and commas belong to the values. A text on one line without a tab is a
    /// single value, as it is, and the line end after the last row is no row. A column whose every value
    /// is in quotes is CSV. `\N` and semicolons have no meaning of their own.
    pub fn of(text: &str, is_table: bool) -> Result<Reading, PasteError> {
        let text = text.strip_prefix(BYTE_ORDER_MARK).unwrap_or(text);
        if text.is_empty() {
            return Err(PasteError::Nothing);
        }
        if text.len() > MAX_BYTES {
            return Err(PasteError::TooLarge);
        }
        let line = text.strip_suffix('\n').unwrap_or(text);
        let line = line.strip_suffix('\r').unwrap_or(line);
        if !line.contains(['\t', '\n', '\r']) {
            let one = if line.is_empty() {
                Pasted::Blank
            } else {
                Pasted::Text(line.into())
            };
            return Ok(Reading::Block(Block::filled(one, 1)));
        }
        let has_commas = text.contains(',');
        if is_table || !(has_commas || text.starts_with('"')) {
            return tab_separated(text).map(Reading::Block);
        }
        let records = comma_separated(text);
        let holds = |is_it: fn(&Field) -> bool| {
            let records = records.as_deref().unwrap_or_default();
            records.iter().flatten().any(is_it)
        };
        let (has_open_tab, has_lines) = (holds(Field::has_open_tab), holds(Field::has_lines));
        let is_quoted = !text.contains('\t') && records.as_deref().is_ok_and(is_quoted_column);
        let csv = records.and_then(Block::foreign);
        if is_quoted {
            return csv.map(Reading::Block);
        }
        if !has_commas {
            return tab_separated(text).map(Reading::Block);
        }
        let is_csv = csv
            .as_ref()
            .is_ok_and(|csv| csv.columns() > 1 && (csv.rows.len() > 1 || has_lines));
        if text.contains('\t') {
            return match csv {
                Ok(csv) if is_csv && !has_open_tab => Ok(Reading::Block(csv)),
                _ => tab_separated(text).map(Reading::Block),
            };
        }
        let lines = tab_separated(text)?;
        let asks = is_csv || (csv.is_err() && (holds_commas(text) || text.contains(",\"")));
        Ok(if asks {
            Reading::Commas { lines, csv }
        } else {
            Reading::Block(lines)
        })
    }
}

/// Whether one value may go in `cells` cells: a selection can cover any number of them.
pub fn check_filling(value: &Pasted, cells: usize) -> Result<(), PasteError> {
    let bytes = match value {
        Pasted::Text(text) => text.len(),
        Pasted::Null | Pasted::Blank => 0,
    };
    if cells > MAX_CELLS || bytes.saturating_mul(cells) > MAX_BYTES {
        return Err(PasteError::FillsTooMuch);
    }
    Ok(())
}

impl Block {
    /// The cells Quary copied: an empty field is `NULL` and a quoted empty one is empty text.
    pub fn from_cells(text: &str) -> Result<Block, PasteError> {
        let records = records(text, '\t', Quoting::Strict, LastLineEnd::StartsRow)?;
        Block::new(records, |field| {
            if field.text.is_empty() && !field.is_quoted {
                Pasted::Null
            } else {
                Pasted::Text(field.text.into())
            }
        })
    }

    /// The cells of another program, where an empty field does not say what it is.
    fn foreign(records: Vec<Vec<Field>>) -> Result<Block, PasteError> {
        Block::new(records, |field| {
            if field.text.is_empty() {
                Pasted::Blank
            } else {
                Pasted::Text(field.text.into())
            }
        })
    }

    fn new(records: Vec<Vec<Field>>, cell: impl Fn(Field) -> Pasted) -> Result<Block, PasteError> {
        let first = records.first().map_or(0, Vec::len);
        if let Some((i, record)) = records.iter().enumerate().find(|(_, record)| record.len() != first) {
            return Err(PasteError::Ragged {
                row: i + 1,
                cells: record.len(),
                first,
            });
        }
        let row = |record: Vec<Field>| record.into_iter().map(&cell).collect();
        Ok(Block {
            rows: records.into_iter().map(row).collect(),
        })
    }

    /// One row of `columns` cells that all are `value`.
    pub fn filled(value: Pasted, columns: usize) -> Block {
        Block {
            rows: vec![vec![value; columns]],
        }
    }

    pub fn rows(&self) -> &[Vec<Pasted>] {
        &self.rows
    }

    /// How many cells each row has.
    pub fn columns(&self) -> usize {
        self.rows.first().map_or(0, Vec::len)
    }

    /// Its value when it is a single one.
    pub fn single(&self) -> Option<&Pasted> {
        match self.rows.as_slice() {
            [row] => match row.as_slice() {
                [one] => Some(one),
                _ => None,
            },
            _ => None,
        }
    }
}

/// A value between delimiters, without the quotes around it.
#[derive(Debug, PartialEq, Eq)]
struct Field {
    text: String,
    is_quoted: bool,
}

impl Field {
    fn has_open_tab(&self) -> bool {
        !self.is_quoted && self.text.contains('\t')
    }

    fn has_lines(&self) -> bool {
        self.is_quoted && self.text.contains(['\n', '\r'])
    }
}

/// What a line end after the last row stands for.
#[derive(Clone, Copy, PartialEq, Eq)]
enum LastLineEnd {
    EndsRow,
    /// A row with one empty field follows it.
    StartsRow,
}

/// What a field is followed by.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Next {
    Field,
    Row,
    End,
}

/// When a quote at the start of a field opens a quoted one.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Quoting {
    /// Always, and nothing may follow the closing quote.
    Strict,
    /// As spreadsheets quote: only a value with a delimiter, a line end or a quote that is doubled.
    /// Any other quote is part of the value.
    Needed,
    /// [`Quoting::Needed`], but a quote right before a delimiter or a line end is a value of its own,
    /// such as a mark for inches or for the same as above.
    NeededUnlessAlone,
}

struct Reader<'a> {
    rest: &'a str,
    delimiter: char,
    quoting: Quoting,
    line: usize,
}

impl Reader<'_> {
    fn field(&mut self) -> Result<Field, PasteError> {
        let Some(inside) = self.rest.strip_prefix('"') else {
            return Ok(self.plain());
        };
        let ends = [self.delimiter, '\n', '\r'];
        if self.quoting == Quoting::NeededUnlessAlone && inside.starts_with(ends) {
            return Ok(self.plain());
        }
        let Some((text, rest)) = quoted(inside) else {
            return match self.quoting {
                Quoting::Strict => Err(PasteError::Unclosed { line: self.line }),
                Quoting::Needed | Quoting::NeededUnlessAlone => Ok(self.plain()),
            };
        };
        let is_whole = rest.is_empty() || rest.starts_with(ends);
        if self.quoting != Quoting::Strict && !(is_whole && text.contains([self.delimiter, '\n', '\r', '"'])) {
            return Ok(self.plain());
        }
        self.rest = rest;
        self.line += line_ends(&text);
        if !is_whole {
            return Err(PasteError::AfterQuote { line: self.line });
        }
        Ok(Field { text, is_quoted: true })
    }

    /// The field up to the next delimiter or line end, with its quotes as they are.
    fn plain(&mut self) -> Field {
        let end = self.rest.find([self.delimiter, '\n', '\r']);
        let (text, rest) = self.rest.split_at(end.unwrap_or(self.rest.len()));
        self.rest = rest;
        Field {
            text: text.to_owned(),
            is_quoted: false,
        }
    }

    fn next(&mut self) -> Next {
        if let Some(rest) = self.rest.strip_prefix(self.delimiter) {
            self.rest = rest;
            return Next::Field;
        }
        let rest = self.rest.strip_prefix("\r\n");
        match rest.or_else(|| self.rest.strip_prefix(['\n', '\r'])) {
            Some(rest) => {
                self.rest = rest;
                self.line += 1;
                Next::Row
            }
            None => Next::End,
        }
    }
}

/// The value whose opening quote comes right before `inside`, and what follows its closing one.
fn quoted(mut inside: &str) -> Option<(String, &str)> {
    let mut text = String::new();
    loop {
        let (before, after) = inside.split_once('"')?;
        text.push_str(before);
        let Some(doubled) = after.strip_prefix('"') else {
            return Some((text, after));
        };
        text.push('"');
        inside = doubled;
    }
}

fn line_ends(text: &str) -> usize {
    text.matches(['\n', '\r']).count() - text.matches("\r\n").count()
}

/// The fields of each row of `text`. A quoted field ends at its closing quote, and may hold
/// delimiters, line ends and doubled quotes.
fn records(text: &str, delimiter: char, quoting: Quoting, last: LastLineEnd) -> Result<Vec<Vec<Field>>, PasteError> {
    if text.len() > MAX_BYTES {
        return Err(PasteError::TooLarge);
    }
    let mut reader = Reader {
        rest: text,
        delimiter,
        quoting,
        line: 1,
    };
    let mut records = Vec::new();
    let mut record = Vec::new();
    for _ in 0..MAX_CELLS {
        record.push(reader.field()?);
        let next = reader.next();
        if next == Next::Field {
            continue;
        }
        records.push(std::mem::take(&mut record));
        if next == Next::End || (reader.rest.is_empty() && last == LastLineEnd::EndsRow) {
            return Ok(records);
        }
    }
    Err(PasteError::TooLarge)
}

/// The rows of a text with tabs between its values. A quote alone in a cell is taken for one, unless
/// the rows only come out as wide as each other when it opens a value that starts with a line end.
fn tab_separated(text: &str) -> Result<Block, PasteError> {
    let read = |quoting| records(text, '\t', quoting, LastLineEnd::EndsRow).and_then(Block::foreign);
    match read(Quoting::NeededUnlessAlone) {
        Err(fault @ PasteError::Ragged { .. }) => read(Quoting::Needed).map_err(|_| fault),
        block => block,
    }
}

/// The rows of a text with commas between its values, without the empty lines at its end.
fn comma_separated(text: &str) -> Result<Vec<Vec<Field>>, PasteError> {
    let mut records = records(text, ',', Quoting::Strict, LastLineEnd::EndsRow)?;
    let is_empty = |record: &Vec<Field>| matches!(record.as_slice(), [one] if one.text.is_empty() && !one.is_quoted);
    while records.len() > 1 && records.last().is_some_and(is_empty) {
        records.pop();
    }
    Ok(records)
}

/// Whether `records` are one column with every value in quotes. A value that starts with a line end
/// more likely stands between two quotes that are values of their own, such as marks for inches.
fn is_quoted_column(records: &[Vec<Field>]) -> bool {
    records.iter().all(|record| match record.as_slice() {
        [one] => one.is_quoted && !one.text.starts_with(['\n', '\r']),
        _ => false,
    })
}

/// Whether at least half of the lines that hold something hold a comma, so that the text may be CSV with a fault.
fn holds_commas(text: &str) -> bool {
    let lines = text.split(['\n', '\r']).filter(|line| !line.is_empty());
    let (with, all) = lines.fold((0, 0), |(with, all), line| {
        (with + usize::from(line.contains(',')), all + 1)
    });
    with * 2 >= all
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text(value: &str) -> Pasted {
        Pasted::Text(value.into())
    }

    fn block(text: &str) -> Block {
        match Reading::of(text, false) {
            Ok(Reading::Block(block)) => block,
            other => panic!("{text:?} is read as {other:?}"),
        }
    }

    fn rows(text: &str) -> Vec<Vec<Pasted>> {
        block(text).rows
    }

    /// One column with `values`.
    fn column(values: &[&str]) -> Vec<Vec<Pasted>> {
        values.iter().map(|value| vec![text(value)]).collect()
    }

    fn commas(text: &str) -> (Block, Result<Block, PasteError>) {
        match Reading::of(text, false) {
            Ok(Reading::Commas { lines, csv }) => (lines, csv),
            other => panic!("{text:?} is read as {other:?}"),
        }
    }

    #[test]
    fn quoted_fields_keep_tabs_line_ends_and_doubled_quotes() {
        let pasted = rows("\"a\tb\"\t\"one\ntwo\r\nthree\"\r\n\"say \"\"hi\"\"\"\tplain \"quote\"\r\n");
        assert_eq!(
            pasted,
            [
                [text("a\tb"), text("one\ntwo\r\nthree")],
                [text("say \"hi\""), text("plain \"quote\"")],
            ]
        );
    }

    #[test]
    fn every_line_end_ends_a_row_and_the_last_one_starts_none() {
        for end in ["\n", "\r\n", "\r"] {
            let cells = [[text("1"), text("2")], [text("3"), text("4")]];
            assert_eq!(rows(&format!("1\t2{end}3\t4")), cells, "{end:?}");
            assert_eq!(rows(&format!("1\t2{end}3\t4{end}")), cells, "{end:?}");
        }
        assert_eq!(rows("1\n\n"), [[text("1")], [Pasted::Blank]]);
        assert_eq!(
            rows("1\t\n\t2\n"),
            [[text("1"), Pasted::Blank], [Pasted::Blank, text("2")]]
        );
    }

    #[test]
    fn one_line_without_a_tab_is_a_value_as_it_is() {
        for value in ["Smith, John", "\"so\" she said", "\"", "  12 "] {
            assert_eq!(block(value).single(), Some(&text(value)));
            assert_eq!(rows(&format!("{value}\r\n")), [[text(value)]]);
        }
        assert_eq!(rows("\n"), [[Pasted::Blank]]);
        assert_eq!(
            rows("\u{feff}ada\n"),
            [[text("ada")]],
            "a byte order mark is no part of it"
        );
        for nothing in ["", "\u{feff}"] {
            assert_eq!(Reading::of(nothing, false), Err(PasteError::Nothing));
        }
    }

    #[test]
    fn a_single_quoted_value_with_a_line_end_is_one_cell() {
        assert_eq!(rows("\"one\ntwo\"\n"), [[text("one\ntwo")]]);
    }

    #[test]
    fn a_quote_that_quotes_nothing_is_part_of_the_value() {
        for (copied, cells) in [
            ("\"a\"\tb\n", vec![vec![text("\"a\""), text("b")]]),
            ("\"abc\" def\tb\n", vec![vec![text("\"abc\" def"), text("b")]]),
            (
                "\"\tx\n\"\ty\n",
                vec![vec![text("\""), text("x")], vec![text("\""), text("y")]],
            ),
            ("\"\t\"\tx\n", vec![vec![text("\""), text("\""), text("x")]]),
            ("\"\n\"\n", column(&["\"", "\""])),
            ("\"one\ntwo\n", column(&["\"one", "two"])),
            ("5\"\n\"so\"\n", column(&["5\"", "\"so\""])),
        ] {
            assert_eq!(rows(copied), cells, "{copied:?}");
        }
    }

    #[test]
    fn a_quoted_value_that_starts_with_a_line_end_is_known_by_its_row() {
        assert_eq!(
            rows("\"\nfloor 2\"\t7\nattic\t8\n"),
            [[text("\nfloor 2"), text("7")], [text("attic"), text("8")]]
        );
    }

    #[test]
    fn lines_with_as_many_commas_each_are_a_column_or_csv() {
        for (copied, column_of, csv_of) in [
            ("1,5\n2,5\n", ["1,5", "2,5"], [["1", "5"], ["2", "5"]]),
            (
                "Smith, John\r\nDoe, Jane\r\n",
                ["Smith, John", "Doe, Jane"],
                [["Smith", " John"], ["Doe", " Jane"]],
            ),
        ] {
            let (lines, csv) = commas(copied);
            assert_eq!(lines.rows, column(&column_of), "{copied:?}");
            let csv_of = csv_of.map(|row| row.map(text));
            assert_eq!(csv.expect("it is csv too").rows, csv_of, "{copied:?}");
        }
        let (_, csv) = commas("1,\"Smith, John\",\n2,x,y\n\n\n");
        assert_eq!(
            csv.map(|csv| csv.rows),
            Ok(vec![
                vec![text("1"), text("Smith, John"), Pasted::Blank],
                vec![text("2"), text("x"), text("y")],
            ]),
            "empty lines at the end are no rows"
        );
        assert_eq!(rows("a, b\nc\nd\n"), column(&["a, b", "c", "d"]));
    }

    #[test]
    fn csv_with_line_ends_in_quotes_is_asked_about_and_not_taken_apart() {
        let (_, csv) = commas("7,\"first line\nsecond line\"");
        assert_eq!(
            csv.map(|csv| csv.rows),
            Ok(vec![vec![text("7"), text("first line\nsecond line")]])
        );
        let (_, short) = commas("1,\"a\nb\nc\nd\",x\n2,\"e\nf\ng\"\n");
        let ragged = PasteError::Ragged {
            row: 2,
            cells: 2,
            first: 3,
        };
        assert_eq!(short, Err(ragged));
        let (_, open) = commas("1,\"a\nb\nc\nd\"\n2,\"e\nf\ng\n");
        assert_eq!(open, Err(PasteError::Unclosed { line: 5 }));
    }

    #[test]
    fn a_column_with_every_value_in_quotes_loses_them() {
        assert_eq!(
            rows("\"Smith, John\"\n\"Doe, Jane\"\n"),
            column(&["Smith, John", "Doe, Jane"]),
            "as Copy as CSV writes them"
        );
        assert_eq!(rows("\"a\nb\"\n\"c\"\n"), column(&["a\nb", "c"]));
        assert_eq!(
            rows("\"Smith, John\"\nAda\n"),
            column(&["\"Smith, John\"", "Ada"]),
            "one without them leaves the others as they are"
        );
        assert_eq!(rows("\"\n\"\n\"\n\"\n"), column(&["\""; 4]), "marks for inches");
    }

    #[test]
    fn tabs_decide_where_there_are_any_or_the_text_came_with_a_table() {
        assert_eq!(
            rows("1,5\t2,5\n3,5\t4,5\n"),
            [[text("1,5"), text("2,5")], [text("3,5"), text("4,5")]]
        );
        assert_eq!(
            rows("1,\"a\tb\"\n2,x\n"),
            [[text("1"), text("a\tb")], [text("2"), text("x")]],
            "a tab in quotes tells nothing apart"
        );
        let lines = Reading::of("1,5\n2,5\n", true).map(|reading| match reading {
            Reading::Block(block) => block.rows,
            Reading::Commas { .. } => Vec::new(),
        });
        assert_eq!(lines, Ok(column(&["1,5", "2,5"])));
    }

    #[test]
    fn csv_with_a_fault_says_which() {
        let fault = |text: &str| commas(text).1.expect_err("the csv has a fault");
        let ragged = PasteError::Ragged {
            row: 3,
            cells: 4,
            first: 3,
        };
        assert_eq!(fault("a,b,c\n1,2,3\n4,5,6,7\n"), ragged);
        assert_eq!(fault("1,\"a\" b\n2,c\n"), PasteError::AfterQuote { line: 1 });
        let json = "{\"a\":1,\"b\":2}\n{\"a\":3,\"b\":4}";
        assert_eq!(fault(json), PasteError::AfterQuote { line: 1 });
        assert_eq!(commas(json).0.rows, column(&["{\"a\":1,\"b\":2}", "{\"a\":3,\"b\":4}"]));
        assert_eq!(fault("1,a\n2,\"c\n"), PasteError::Unclosed { line: 2 });
        assert_eq!(fault(&"1,2\n".repeat(MAX_CELLS / 2 + 1)), PasteError::TooLarge);
    }

    #[test]
    fn a_text_that_is_no_block_says_where() {
        let fault = |text: &str| Reading::of(text, false).expect_err("the text has a fault");
        let cells = |text: &str| Block::from_cells(text).expect_err("the text has a fault");
        assert_eq!(cells("a\tb\n\"c\td\n"), PasteError::Unclosed { line: 2 });
        assert_eq!(cells("\"a\nb\"\tc\n\"d\"e\tf"), PasteError::AfterQuote { line: 3 });
        let ragged = PasteError::Ragged {
            row: 2,
            cells: 1,
            first: 2,
        };
        assert_eq!(fault("a\tb\nc\n"), ragged);
        assert_eq!(
            ragged.to_string(),
            "Row 2 of the pasted text has 1 value, and the first row has 2"
        );
    }

    #[test]
    fn what_quary_copied_tells_null_from_empty_text() {
        let cells = |text: &str| Block::from_cells(text).expect("the text is a block of cells").rows;
        assert_eq!(
            cells("\t\"\"\n\"\"\"x\"\t"),
            [[Pasted::Null, text("")], [text("\"x"), Pasted::Null]]
        );
        assert_eq!(cells("a\n"), [[text("a")], [Pasted::Null]]);
        assert_eq!(cells(""), [[Pasted::Null]]);
    }

    #[test]
    fn a_paste_has_a_largest_size() {
        let most = "x\n".repeat(MAX_CELLS);
        assert_eq!(rows(&most).len(), MAX_CELLS);
        assert_eq!(Reading::of(&format!("{most}x"), false), Err(PasteError::TooLarge));
        let large = "x".repeat(MAX_BYTES + 1);
        assert_eq!(Reading::of(&large, false), Err(PasteError::TooLarge));
        assert_eq!(Block::from_cells(&large), Err(PasteError::TooLarge));
        let half = text(&"x".repeat(MAX_BYTES / 2));
        assert_eq!(check_filling(&half, 2), Ok(()));
        assert_eq!(check_filling(&half, 3), Err(PasteError::FillsTooMuch));
        assert_eq!(check_filling(&Pasted::Null, MAX_CELLS), Ok(()));
        assert_eq!(
            check_filling(&Pasted::Null, MAX_CELLS + 1),
            Err(PasteError::FillsTooMuch)
        );
    }
}
