//! What the main window opens on: the command line and `DATABASE_URL`, turned into a source.

use quary_core::connection::{LAUNCH_USAGE, Launch, Link, Password, is_quary_link};

use crate::source::Source;

/// What to show at launch.
#[derive(Default)]
pub struct Opening {
    /// The workspace to open; the welcome window without one.
    pub source: Option<Source>,
    /// What the welcome window says went wrong.
    pub notice: Option<String>,
    /// A `quary://` link to ask about, as if another app had opened it.
    pub link: Option<Password>,
    /// Whether a copy of the app that already runs can take this over: it reads the arguments
    /// itself, but not this process's environment.
    pub hands_over: bool,
}

/// Reads the arguments after the program name and `DATABASE_URL`. A URL on the command line that
/// cannot be opened is an error; one from the environment, which may be meant for another
/// program, only leaves a notice. Neither message repeats the URL.
pub fn opening(args: &[String], database_url: Option<String>) -> Result<Opening, String> {
    let refused = |err: String| format!("{err}\n{LAUNCH_USAGE}");
    let mut hands_over = true;
    let source = match Launch::read(args, database_url).map_err(|err| err.to_string())? {
        Launch::Welcome => {
            return Ok(Opening {
                hands_over,
                ..Opening::default()
            });
        }
        Launch::Demo => Source::demo(),
        Launch::Url(url) if is_quary_link(url.expose()) => {
            Link::read(url.expose()).map_err(|err| refused(err.to_string()))?;
            return Ok(Opening {
                link: Some(url),
                hands_over,
                ..Opening::default()
            });
        }
        Launch::Url(url) => {
            hands_over = Link::read(url.expose()).is_ok();
            Source::from_url(&url).map_err(refused)?
        }
        Launch::Environment(url) => match Source::from_url(&url) {
            Ok(source) => {
                hands_over = false;
                source
            }
            Err(err) => {
                return Ok(Opening {
                    notice: Some(format!("DATABASE_URL was not opened: {err}")),
                    ..Opening::default()
                });
            }
        },
    };
    Ok(Opening {
        source: Some(source),
        hands_over,
        ..Opening::default()
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const BROKEN: &str = "postgres://app:hunter2@localhost:port/shop";
    const UNKNOWN_MYSQL_OPTION: &str = "mysql://app:hunter2@localhost/shop?schema=public";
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
    fn a_link_of_the_app_s_own_waits_for_a_question() {
        let link = "quary://connect?id=0123";
        let opening = open(&[link], None);
        assert!(opening.is_err(), "0123 is no connection's id");
        let link = format!(
            "quary://connect?id={}",
            quary_core::connection::ConnectionId::generate()
        );
        let opening = open(&[&link], None).expect("the app starts");
        assert!(opening.source.is_none() && opening.hands_over);
        assert_eq!(opening.link, Some(Password::new(link)));
    }

    #[test]
    fn only_what_the_arguments_say_in_full_goes_to_a_running_copy() {
        let url = "postgres://localhost/shop";
        let hands_over = |args: &[&str], env| open(args, env).map(|opening| opening.hands_over);
        assert_eq!(hands_over(&[], None), Ok(true));
        assert_eq!(hands_over(&["--demo"], None), Ok(true));
        assert_eq!(hands_over(&[url], None), Ok(true));
        assert_eq!(hands_over(&[], Some(url)), Ok(false));
        assert_eq!(hands_over(&[], Some(BROKEN)), Ok(false));
        assert_eq!(hands_over(&["host=localhost dbname=shop"], None), Ok(false));
    }

    #[test]
    fn a_bad_url_on_the_command_line_is_an_error_without_its_password() {
        for url in [BROKEN, UNKNOWN_MYSQL_OPTION, UNKNOWN_OPTION, UNQUOTED] {
            for args in [&[url][..], &["--url", url]] {
                let err = open(args, None).err().expect("the URL is refused");
                assert!(!err.contains("hunter2") && err.contains(LAUNCH_USAGE), "{err}");
            }
        }
    }

    #[test]
    fn a_bad_url_in_the_environment_leaves_a_notice_without_its_password() {
        for url in [BROKEN, UNKNOWN_MYSQL_OPTION, UNKNOWN_OPTION, UNQUOTED] {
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
