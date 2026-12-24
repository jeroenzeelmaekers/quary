//! What a run of the suite found.

use std::fmt;
use std::io::Write;

/// How one case ended.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Verdict {
    Passed,
    /// The case did not run, with the capability the driver does not claim.
    Skipped(String),
    Failed(String),
}

/// One case of a [`Report`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Reported {
    pub name: &'static str,
    pub verdict: Verdict,
    /// The parts of the case that were left out, and why.
    pub notes: Vec<String>,
}

/// Every case of a run, in order.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Report {
    pub driver: String,
    /// The version of the server, empty when it did not say.
    pub server: String,
    pub cases: Vec<Reported>,
}

impl Report {
    pub fn failures(&self) -> impl Iterator<Item = (&'static str, &str)> {
        self.cases.iter().filter_map(|case| match &case.verdict {
            Verdict::Failed(why) => Some((case.name, why.as_str())),
            _ => None,
        })
    }

    pub fn skipped(&self) -> impl Iterator<Item = (&'static str, &str)> {
        self.cases.iter().filter_map(|case| match &case.verdict {
            Verdict::Skipped(why) => Some((case.name, why.as_str())),
            _ => None,
        })
    }

    /// Everything the suite did not check, as the report shows it: each skipped case and each part of a
    /// case that was left out. A driver's test pins the list, so that a claim that goes missing shows.
    pub fn unchecked(&self) -> Vec<String> {
        self.cases
            .iter()
            .flat_map(|case| {
                let skipped = match &case.verdict {
                    Verdict::Skipped(why) => Some(why),
                    _ => None,
                };
                skipped
                    .into_iter()
                    .chain(&case.notes)
                    .map(move |why| format!("{}: {why}", case.name))
            })
            .collect()
    }

    pub fn passed(&self) -> usize {
        self.cases.iter().filter(|case| case.verdict == Verdict::Passed).count()
    }

    /// Prints the report past the test harness, which hides what a passing test prints, so that a
    /// skipped case always shows.
    ///
    /// # Panics
    /// When a case failed or none passed.
    pub fn assert_passed(&self) {
        let _ = write!(std::io::stderr().lock(), "\n{self}");
        assert!(self.failures().next().is_none(), "the driver does not conform:\n{self}");
        assert!(self.passed() > 0, "no case ran:\n{self}");
    }
}

impl fmt::Display for Report {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let server = match self.server.as_str() {
            "" => String::new(),
            version => format!(" on {version}"),
        };
        writeln!(
            f,
            "conformance of the {} driver{server}: {} passed, {} skipped, {} failed",
            self.driver,
            self.passed(),
            self.skipped().count(),
            self.failures().count()
        )?;
        for case in &self.cases {
            match &case.verdict {
                Verdict::Passed => {}
                Verdict::Skipped(why) => writeln!(f, "  skipped  {}: {why}", case.name)?,
                Verdict::Failed(why) => writeln!(f, "  FAILED   {}: {why}", case.name)?,
            }
            for note in &case.notes {
                writeln!(f, "  left out {}: {note}", case.name)?;
            }
        }
        Ok(())
    }
}
