//! What the main window opens on: the command line and `DATABASE_URL`, turned into a source.

use quary_core::connection::{LAUNCH_USAGE, Launch};

use crate::source::Source;

/// What to show at launch.
#[derive(Default)]
pub struct Opening {
    /// The workspace to open; the welcome window without one.
    pub source: Option<Source>,
    /// What the welcome window says went wrong.
    pub notice: Option<String>,
}

/// Reads the arguments after the program name and `DATABASE_URL`. A URL on the command line that
/// cannot be opened is an error; one from the environment, which may be meant for another
/// program, only leaves a notice. Neither message repeats the URL.
pub fn opening(args: &[String], database_url: Option<String>) -> Result<Opening, String> {
    let source = match Launch::read(args, database_url).map_err(|err| err.to_string())? {
        Launch::Welcome => return Ok(Opening::default()),
        Launch::Demo => Source::demo(),
        Launch::Url(url) => Source::from_url(&url).map_err(|err| format!("{err}\n{LAUNCH_USAGE}"))?,
        Launch::Environment(url) => match Source::from_url(&url) {
            Ok(source) => source,
            Err(err) => {
                return Ok(Opening {
                    source: None,
                    notice: Some(format!("DATABASE_URL was not opened: {err}")),
                });
            }
        },
    };
    Ok(Opening {
        source: Some(source),
        notice: None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const BROKEN: &str = "postgres://app:hunter2@localhost:port/shop";
    const MYSQL: &str = "mysql://app:hunter2@localhost/shop";
    const UNKNOWN_OPTION: &str = "postgres://app:hunter2@localhost/shop?schema=public";
    const UNQUOTED: &str = "host=localhost password=correct hunter2";

    fn open(args: &[&str], database_url: Option<&str>) -> Result<Opening, String> {
        let args: Vec<String> = args.iter().map(|arg| arg.to_string()).collect();
        opening(&args, database_url.map(str::to_owned))
    }

    fn name(opening: Opening) -> Option<String> {
        opening.source.map(|source| source.name)
    }

    #[test]
    fn a_url_the_demo_or_nothing_is_opened() {
        let url = "postgres://app:hunter2@localhost/shop";
        assert_eq!(open(&[url], None).map(name), Ok(Some("shop".to_owned())));
        assert_eq!(open(&[], Some(url)).map(name), Ok(Some("shop".to_owned())));
        assert_eq!(open(&["--demo"], None).map(name), Ok(Some("Demo".to_owned())));
        assert_eq!(open(&[], None).map(name), Ok(None));
    }

    #[test]
    fn a_bad_url_on_the_command_line_is_an_error_without_its_password() {
        for url in [BROKEN, MYSQL, UNKNOWN_OPTION, UNQUOTED] {
            for args in [&[url][..], &["--url", url]] {
                let err = open(args, None).err().expect("the URL is refused");
                assert!(!err.contains("hunter2") && err.contains(LAUNCH_USAGE), "{err}");
            }
        }
    }

    #[test]
    fn a_bad_url_in_the_environment_leaves_a_notice_without_its_password() {
        for url in [BROKEN, MYSQL, UNKNOWN_OPTION, UNQUOTED] {
            let opening = open(&[], Some(url)).expect("the app starts");
            assert!(opening.source.is_none());
            let notice = opening.notice.expect("it says why");
            assert!(
                notice.contains("DATABASE_URL") && !notice.contains("hunter2"),
                "{notice}"
            );
        }
    }
}
