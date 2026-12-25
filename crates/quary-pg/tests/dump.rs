//! Real `pg_dump` output of the fixture schema, split as it is read and run statement by statement
//! into an empty database. `scripts/check integration` writes the dumps with
//! `scripts/fixture-dumps` and names their directory in `QUARY_TEST_POSTGRES_DUMPS`; without it
//! the test skips itself, except in CI, where it fails.

use std::error::Error;
use std::fs::File;
use std::io::Write;
use std::path::{Path, PathBuf};

use postgres::{Client, Config, NoTls};
use quary_core::driver::{ConnectionTarget, Driver};
use quary_core::split::{Flavor, Piece, StatementReader, Syntax};
use quary_core::sql_file::{End, Mode, Watched, run_file};
use quary_pg::PgDriver;
use quary_testkit::Server;

const DUMPS: &str = "QUARY_TEST_POSTGRES_DUMPS";
const RESTORED: &str = "quary_restored";
const TABLES: &str = "SELECT format('%I.%I', n.nspname, c.relname) FROM pg_class c \
    JOIN pg_namespace n ON n.oid = c.relnamespace \
    WHERE n.nspname = 'public' AND c.relkind IN ('r', 'p', 'm') ORDER BY 1";

type Outcome<T> = Result<T, Box<dyn Error>>;

fn dumps(directory: &str) -> Outcome<Vec<PathBuf>> {
    let mut paths = Vec::new();
    for entry in std::fs::read_dir(directory)? {
        let path = entry?.path();
        if path.extension().is_some_and(|extension| extension == "sql") {
            paths.push(path);
        }
    }
    paths.sort();
    Ok(paths)
}

fn syntax_of(dump: &Path) -> Syntax {
    let escaped = dump.file_stem().is_some_and(|stem| stem == "escaped-strings");
    Syntax {
        backslash_escapes: escaped,
        ..Flavor::Postgres.into()
    }
}

fn copy(client: &mut Client, sql: &str, rows: &[u8]) -> Outcome<()> {
    let mut writer = client.copy_in(sql)?;
    writer.write_all(rows)?;
    writer.finish()?;
    Ok(())
}

/// Runs the dump and returns how many statements it held. Each goes through the extended
/// protocol, where the server refuses text that holds more than one.
fn restore(client: &mut Client, dump: &Path) -> Outcome<usize> {
    let mut reader = StatementReader::new(File::open(dump)?, syntax_of(dump));
    let mut pending: Option<(String, Vec<u8>)> = None;
    let mut count = 0;
    loop {
        let piece = reader.next_piece()?;
        if let Some(Piece::CopyData(rows)) = &piece {
            let (_, copied) = pending.as_mut().ok_or("rows without a COPY before them")?;
            copied.extend_from_slice(rows);
            continue;
        }
        if let Some((sql, rows)) = pending.take() {
            copy(client, &sql, &rows).map_err(|err| format!("{sql}: {err:?}"))?;
        }
        let Some(Piece::Statement(found)) = piece else {
            return Ok(count);
        };
        count += 1;
        let text = found.text()?;
        if found.statement.unterminated {
            return Err(format!("left open: {text}").into());
        }
        if found.statement.copy_data.is_some() {
            pending = Some((text.to_owned(), Vec::new()));
        } else {
            client
                .execute(text, &[])
                .map_err(|err| format!("{}: {err:?}", text.chars().take(300).collect::<String>()))?;
        }
    }
}

/// Restores the dump as Run SQL File does, which reads the syntax from the dump's own settings.
fn run_as_file(url: &str, dump: &Path) -> Outcome<()> {
    let (server, _) = url.rsplit_once('/').ok_or("the URL names a database")?;
    let mut session = PgDriver.connect(&ConnectionTarget::new(format!("{server}/{RESTORED}")))?;
    let file = Watched::open(dump)?;
    let report = run_file(
        session.as_mut(),
        &file,
        Flavor::Postgres.into(),
        Mode::StopOnError,
        &|| false,
        &|| file.check(),
        &mut |_| {},
    );
    if report.end != End::Completed || report.statements < 80 {
        return Err(format!("{report:?}").into());
    }
    Ok(())
}

fn contents(client: &mut Client) -> Outcome<Vec<(String, String)>> {
    let mut contents = Vec::new();
    for row in client.query(TABLES, &[])? {
        let table: String = row.get(0);
        let sql = format!(
            "SELECT count(*)::text || ' ' || coalesce(sum(hashtext(whole::text)), 0)::text FROM {table} AS whole"
        );
        let summary: String = client.query_one(sql.as_str(), &[])?.get(0);
        contents.push((table, summary));
    }
    Ok(contents)
}

#[test]
#[ignore = "needs a Postgres server and its dumps"]
fn every_statement_of_a_real_dump_runs_and_restores_the_same_rows() -> Outcome<()> {
    let Ok(directory) = std::env::var(DUMPS) else {
        if std::env::var("CI").is_ok_and(|ci| ci == "true") {
            return Err(format!("{DUMPS} is not set, so CI would pass without splitting a real dump").into());
        }
        eprintln!("skipped: no dumps; write them with `scripts/fixture-dumps` and name their directory in {DUMPS}");
        return Ok(());
    };
    let (url, _) = Server::Postgres.target();
    let mut source = Client::connect(&url, NoTls)?;
    let dumps = dumps(&directory)?;
    assert!(dumps.len() >= 2, "{directory} holds the dumps: {dumps:?}");
    for dump in dumps {
        let name = dump.display();
        let mut empty = || {
            source.batch_execute(&format!("DROP DATABASE IF EXISTS {RESTORED} WITH (FORCE)"))?;
            source.batch_execute(&format!("CREATE DATABASE {RESTORED}"))
        };
        empty()?;
        let mut config: Config = url.parse()?;
        config.dbname(RESTORED);
        let count = restore(&mut config.connect(NoTls)?, &dump).map_err(|err| format!("{name}: {err}"))?;
        assert!(count > 80, "{name} holds {count} statements");
        let restored = contents(&mut config.connect(NoTls)?)?;
        assert!(restored.len() >= 10, "{name}: {restored:?}");
        empty()?;
        run_as_file(&url, &dump).map_err(|err| format!("{name}: {err}"))?;
        assert_eq!(
            restored,
            contents(&mut config.connect(NoTls)?)?,
            "{name}, run as a file"
        );
        assert_eq!(restored, contents(&mut source)?, "{name}");
    }
    source.batch_execute(&format!("DROP DATABASE {RESTORED} WITH (FORCE)"))?;
    Ok(())
}
