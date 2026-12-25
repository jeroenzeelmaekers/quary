use super::*;

/// The size of each file: the one the issue names when the build is optimized. A build that is not
/// would take minutes over it, and shows growth with less.
const MEGABYTES: usize = if cfg!(debug_assertions) { 8 } else { 500 };

/// The most text of a file held at one time, for statements and rows that are short.
const MOST_HELD: usize = 256 * 1024;

const INSERT: &[u8] = b"insert into t values (1, 'one; two');\n";
const ROW: &[u8] = b"1042\tO'Brien; & sons\t19.99\n";

/// `block` over and over, made as it is read, for a file of `left` bytes that is never in memory.
struct Generated {
    block: &'static [u8],
    at: usize,
    left: usize,
}

impl Read for Generated {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        let count = buffer.len().min(self.left).min(self.block.len() - self.at);
        buffer[..count].copy_from_slice(&self.block[self.at..self.at + count]);
        self.at = (self.at + count) % self.block.len();
        self.left -= count;
        Ok(count)
    }
}

/// Runs a file of [`MEGABYTES`] on a session that drops what it is sent, and gives how many times
/// it holds `block`.
fn run_generated(head: &'static [u8], block: &'static [u8]) -> (u64, Report) {
    let count = MEGABYTES * 1024 * 1024 / block.len();
    let body = Generated {
        block,
        at: 0,
        left: count * block.len(),
    };
    let mut session = Scripted {
        forgets: true,
        ..Scripted::default()
    };
    let report = run_file(
        &mut session,
        head.chain(body),
        Flavor::Postgres.into(),
        Mode::StopOnError,
        &|| false,
        &|| Ok(()),
        &mut |_| {},
    );
    assert_eq!(report.end, End::Completed);
    (count as u64, report)
}

#[test]
fn a_file_of_inserts_is_never_held_in_memory_however_long_it_is() {
    let (count, report) = run_generated(b"", INSERT);
    assert_eq!(report.statements, count);
    assert!(report.held <= MOST_HELD, "{}", report.held);
}

#[test]
fn the_rows_of_a_copy_are_never_held_in_memory_however_many_there_are() {
    let (_, report) = run_generated(b"copy t from stdin;\n", ROW);
    assert_eq!(report.statements, 1);
    assert!(report.held <= MOST_HELD, "{}", report.held);
}
