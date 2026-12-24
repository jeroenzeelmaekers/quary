//! What Quary writes about itself on this Mac: a rotating log and crash reports. Only text that
//! went through a [`Redactor`], or that is written in the source, can become part of either.

mod crash;
mod log;
mod redact;

use std::fs::{DirBuilder, File, OpenOptions};
use std::io;
use std::path::Path;

pub use crash::{CrashFolder, CrashReport, KEPT_REPORTS};
pub use log::{Level, RotatingLog, line, utc};
pub use redact::{HIDDEN, Redacted, Redactor};

/// Creates `folder` and what is missing above it, open to its owner only.
fn create_folder(folder: &Path) -> io::Result<()> {
    let mut builder = DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(0o700);
    }
    builder.create(folder)
}

/// Opens `path` as `options` say, readable by its owner only when that creates it.
fn open_private(options: &mut OpenOptions, path: &Path) -> io::Result<File> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    options.open(path)
}
