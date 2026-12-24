//! Real `mysqldump` and `mariadb-dump` output of the fixture schemas, split as it is read. There
//! is no MySQL driver yet, so the test writes each statement back behind a delimiter of its own
//! and `scripts/fixture-dumps restore` has the server's own client run them.
//! `scripts/check integration` names the dumps' directory in `QUARY_TEST_MYSQL_DUMPS`; without it
//! the test skips itself, except in CI, where it fails.

use std::error::Error;
use std::fs::File;
use std::io::{BufWriter, Write};

use quary_core::split::{Flavor, Piece, StatementReader};

const DUMPS: &str = "QUARY_TEST_MYSQL_DUMPS";
const DELIMITER: &str = "@@quary@@";

fn holds(bytes: &[u8], wanted: &[u8]) -> bool {
    bytes.windows(wanted.len()).any(|window| window == wanted)
}

#[test]
#[ignore = "needs dumps of the MySQL and MariaDB fixtures"]
fn a_real_mysqldump_splits_into_statements_the_server_can_be_given() -> Result<(), Box<dyn Error>> {
    let Ok(directory) = std::env::var(DUMPS) else {
        if std::env::var("CI").is_ok_and(|ci| ci == "true") {
            return Err(format!("{DUMPS} is not set, so CI would pass without splitting a real dump").into());
        }
        eprintln!("skipped: no dumps; write them with `scripts/fixture-dumps` and name their directory in {DUMPS}");
        return Ok(());
    };
    for server in ["mysql", "mariadb"] {
        let dump = File::open(format!("{directory}/{server}.sql"))?;
        let mut split = BufWriter::new(File::create(format!("{directory}/{server}.statements"))?);
        writeln!(split, "DELIMITER {DELIMITER}")?;
        let mut reader = StatementReader::new(dump, Flavor::MySql);
        let mut count = 0;
        while let Some(piece) = reader.next_piece()? {
            let Piece::Statement(found) = piece else {
                return Err("a MySQL script has no copied rows".into());
            };
            let shown = String::from_utf8_lossy(&found.bytes[..found.bytes.len().min(300)]);
            assert!(!found.statement.unterminated, "{server}: left open: {shown}");
            let is_routine = holds(found.bytes, b"BEGIN\n");
            assert!(
                is_routine || !holds(found.bytes, b";\n"),
                "{server}: more than one statement: {shown}"
            );
            split.write_all(found.bytes)?;
            writeln!(split, "\n{DELIMITER}")?;
            count += 1;
        }
        split.flush()?;
        assert!(count > 100, "{server}: {count} statements");
    }
    Ok(())
}
