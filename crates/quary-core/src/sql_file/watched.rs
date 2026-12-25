//! A file that is watched for changes while it is read.

use std::cell::Cell;
use std::fs::File;
use std::io::{self, Read};
use std::path::Path;
use std::time::SystemTime;

use crate::error::DbError;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Stamp {
    bytes: u64,
    modified: Option<SystemTime>,
}

fn stamp(file: &File) -> Option<Stamp> {
    let metadata = file.metadata().ok().filter(std::fs::Metadata::is_file)?;
    Some(Stamp {
        bytes: metadata.len(),
        modified: metadata.modified().ok(),
    })
}

/// An open file, read through a reference to it, that can tell whether what was read is the file as
/// it was opened: a file another program still writes ends anywhere.
#[derive(Debug)]
pub struct Watched {
    file: File,
    opened: Option<Stamp>,
    read: Cell<u64>,
}

impl Watched {
    pub fn open(path: &Path) -> io::Result<Watched> {
        let file = File::open(path)?;
        Ok(Watched {
            opened: stamp(&file),
            file,
            read: Cell::new(0),
        })
    }

    /// The file's size in bytes when it was opened; `None` for a pipe, which has none.
    pub fn size(&self) -> Option<u64> {
        self.opened.map(|opened| opened.bytes)
    }

    /// Asked at the end of the file: why what was read is not the file as it was opened. A pipe is
    /// never found changed.
    pub fn check(&self) -> Result<(), DbError> {
        let Some(opened) = self.opened else { return Ok(()) };
        if self.read.get() == opened.bytes && stamp(&self.file) == Some(opened) {
            return Ok(());
        }
        Err(DbError {
            hint: Some("Wait until the file is complete, look at what ran, and run it again.".into()),
            ..DbError::new("The file changed while it was being read, so the rest of it did not run")
        })
    }
}

impl Read for &Watched {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        let count = (&self.file).read(buffer)?;
        self.read.set(self.read.get() + count as u64);
        Ok(count)
    }
}

#[cfg(test)]
mod tests {
    use std::fs::OpenOptions;
    use std::io::Write;

    use super::*;
    use crate::storage::test_support::TempDir;

    fn read_after(change: impl FnOnce(&Path)) -> Result<(), DbError> {
        let dir = TempDir::new("watched");
        let path = dir.0.join("a.sql");
        std::fs::write(&path, "select 1; select 2").unwrap();
        let file = Watched::open(&path).unwrap();
        assert_eq!(file.size(), Some(18));
        let mut head = [0; 9];
        (&file).read_exact(&mut head).unwrap();
        change(&path);
        (&file).read_to_end(&mut Vec::new()).unwrap();
        file.check()
    }

    #[test]
    fn a_file_that_grows_or_shrinks_or_is_written_over_is_found_changed() {
        assert_eq!(read_after(|_| {}), Ok(()));
        let grown = read_after(|path| {
            let mut file = OpenOptions::new().append(true).open(path).unwrap();
            file.write_all(b"; select 3").unwrap();
        });
        assert!(grown.is_err());
        let shrunk = read_after(|path| {
            OpenOptions::new().write(true).open(path).unwrap().set_len(12).unwrap();
        });
        assert!(shrunk.is_err());
        let touched = read_after(|path| {
            let file = OpenOptions::new().write(true).open(path).unwrap();
            file.set_modified(SystemTime::UNIX_EPOCH).unwrap();
        });
        assert!(touched.is_err());
    }

    #[test]
    fn a_file_that_was_not_read_to_its_end_is_not_whole() {
        let dir = TempDir::new("watched-part");
        let path = dir.0.join("a.sql");
        std::fs::write(&path, "select 1").unwrap();
        assert!(Watched::open(&path).unwrap().check().is_err());
    }
}
