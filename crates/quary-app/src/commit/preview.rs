//! The SQL of a commit, to read before it is sent.

use quary_core::changes::{Statement, script};
use rune::TextEdit;

/// The most bytes of SQL the preview lays out. Copy takes all of it.
const SHOWN: usize = 64 * 1024;

/// The statements a commit would run.
pub struct Preview {
    /// The first of them, as much as is laid out.
    pub text: TextEdit,
    /// All of them.
    pub sql: String,
    pub statements: usize,
    /// How many of them `text` holds.
    pub shown: usize,
}

impl Preview {
    pub fn new(statements: &[Statement]) -> Preview {
        let mut bytes = 0;
        let fits = statements.iter().take_while(|statement| {
            bytes += statement.sql.len();
            bytes <= SHOWN
        });
        let shown = fits.count().max(1).min(statements.len());
        let sql = script(statements);
        let text = if shown == statements.len() {
            sql.clone()
        } else {
            let texts: Vec<&str> = statements[..shown].iter().map(|s| s.sql.as_str()).collect();
            format!("BEGIN;\n\n{};\n", texts.join(";\n\n"))
        };
        Preview {
            text: TextEdit::new(text),
            sql,
            statements: statements.len(),
            shown,
        }
    }
}
