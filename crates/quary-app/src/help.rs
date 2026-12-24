//! The Help menu: the user guide and where to report a problem.

use rune::Tx;

use crate::commands::Command;

const GUIDE: &str = "help.guide";
const REPORT: &str = "help.report_issue";

const GUIDE_URL: &str = "https://github.com/jeroenzeelmaekers/quary#readme";
const REPORT_URL: &str = "https://github.com/jeroenzeelmaekers/quary/issues/new";

pub const COMMANDS: &[Command] = &[
    Command {
        id: GUIDE,
        title: "Quary Help",
        category: "Help",
        default_keys: "",
        enabled: |_| true,
        run: |_, tx| open(GUIDE_URL, tx),
    },
    Command {
        id: REPORT,
        title: "Report an Issue…",
        category: "Help",
        default_keys: "",
        enabled: |_| true,
        run: |_, tx| open(REPORT_URL, tx),
    },
];

fn open(url: &str, tx: &mut Tx) {
    if let Err(err) = tx.open_url(url) {
        eprintln!("quary: {url} could not be opened: {err}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_help_command_opens_a_link_rune_accepts() {
        for url in [GUIDE_URL, REPORT_URL] {
            assert!(Tx::default().open_url(url).is_ok(), "{url}");
        }
    }
}
