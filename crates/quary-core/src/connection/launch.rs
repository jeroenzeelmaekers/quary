use std::fmt;

use super::url::Password;

/// How the command line is used, for an error to end with.
pub const LAUNCH_USAGE: &str = "usage: quary [--demo | <url or SQLite file> | --url <url or SQLite file>]";
/// Prefixes of the `-Name value` arguments macOS reads as preferences.
const SYSTEM_OPTIONS: [&str; 2] = ["-NS", "-Apple"];

/// What to open at launch. A URL is kept as a secret, since it may hold a password.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Launch {
    /// Nothing was asked for: the welcome window.
    Welcome,
    /// Generated data.
    Demo,
    /// The server at a URL given on the command line.
    Url(Password),
    /// The server at the URL in `DATABASE_URL`.
    Environment(Password),
}

/// Why the command line was refused. It never repeats a URL.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LaunchError(String);

impl fmt::Display for LaunchError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}\n{LAUNCH_USAGE}", self.0)
    }
}

impl std::error::Error for LaunchError {}

impl Launch {
    /// Reads the arguments after the program name: `--demo`, then a URL on its own or after
    /// `--url`, then `database_url`, the value of `DATABASE_URL`.
    pub fn read(args: &[String], database_url: Option<String>) -> Result<Launch, LaunchError> {
        let mut demo = false;
        let mut url = None;
        let mut rest = args.iter();
        while let Some(arg) = rest.next() {
            let given = if arg == "--demo" {
                demo = true;
                continue;
            } else if arg == "--url" {
                rest.next().map(String::as_str).unwrap_or_default()
            } else if let Some(value) = arg.strip_prefix("--url=") {
                value
            } else if SYSTEM_OPTIONS.iter().any(|prefix| arg.starts_with(prefix)) {
                rest.next();
                continue;
            } else if arg.starts_with('-') {
                return Err(unknown_option(arg));
            } else {
                arg.as_str()
            };
            if given.trim().is_empty() {
                return Err(LaunchError("the URL is empty".to_owned()));
            }
            if url.replace(Password::new(given)).is_some() {
                return Err(LaunchError("give one URL".to_owned()));
            }
        }
        if demo {
            return Ok(Launch::Demo);
        }
        let ambient = database_url.filter(|url| !url.trim().is_empty());
        Ok(match (url, ambient) {
            (Some(url), _) => Launch::Url(url),
            (None, Some(url)) => Launch::Environment(Password::new(url)),
            (None, None) => Launch::Welcome,
        })
    }
}

/// Names the option only when it is a plain word, so `--password=…` shows no value.
fn unknown_option(arg: &str) -> LaunchError {
    let name = arg.split('=').next().unwrap_or_default();
    let plain = name.len() <= 32 && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '-');
    LaunchError(match plain {
        true => format!("there is no option {name}"),
        false => "there is an unknown option".to_owned(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const URL: &str = "postgres://app:hunter2@localhost/shop";

    fn read(args: &[&str], database_url: Option<&str>) -> Result<Launch, LaunchError> {
        let args: Vec<String> = args.iter().map(|arg| arg.to_string()).collect();
        Launch::read(&args, database_url.map(str::to_owned))
    }

    fn url() -> Result<Launch, LaunchError> {
        Ok(Launch::Url(Password::new(URL)))
    }

    #[test]
    fn a_url_opens_on_its_own_or_after_its_flag() {
        assert_eq!(read(&[URL], None), url());
        assert_eq!(read(&["--url", URL], None), url());
        assert_eq!(read(&[&format!("--url={URL}")], None), url());
    }

    #[test]
    fn the_demo_comes_before_a_url_and_a_url_before_the_environment() {
        assert_eq!(read(&["--demo", URL], Some(URL)), Ok(Launch::Demo));
        assert_eq!(read(&[URL], Some("postgres://localhost/other")), url());
        assert_eq!(read(&[], Some(URL)), Ok(Launch::Environment(Password::new(URL))));
    }

    #[test]
    fn nothing_given_opens_the_welcome_window() {
        assert_eq!(read(&[], None), Ok(Launch::Welcome));
        assert_eq!(read(&[], Some(" ")), Ok(Launch::Welcome));
    }

    #[test]
    fn preferences_macos_reads_are_passed_over_with_their_value() {
        let args = ["-AppleLanguages", "(nl)", URL, "-NSDocumentRevisionsDebugMode", "YES"];
        assert_eq!(read(&args, None), url());
    }

    #[test]
    fn a_missing_a_second_and_an_unknown_argument_are_refused() {
        for args in [&["--url"][..], &["--url="], &[""], &[URL, URL], &["--demos"]] {
            assert!(read(args, None).is_err(), "{args:?}");
        }
        let unknown = read(&["--demos"], None).unwrap_err().to_string();
        assert!(unknown.contains("--demos") && unknown.contains("usage"), "{unknown}");
    }

    #[test]
    fn a_password_reaches_neither_an_error_nor_a_debug_print() {
        for args in [
            &[URL, URL][..],
            &["--password=hunter2"],
            &["--postgres://app:hunter2@localhost"],
            &[&format!("--uri={URL}")],
        ] {
            let error = read(args, None).unwrap_err();
            assert!(!format!("{error} {error:?}").contains("hunter2"), "{error}");
        }
        for launch in [read(&[URL], None), read(&[], Some(URL))] {
            assert!(!format!("{launch:?}").contains("hunter2"));
        }
    }
}
