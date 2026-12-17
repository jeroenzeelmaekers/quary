use super::args::LOCAL_ADDRESS;

const TEXT_LIMIT: usize = 16 * 1024;
const NOISE: [&str; 4] = ["debug", "openssh_", "authenticated to ", "warning: permanently added"];

/// What `ssh -v` wrote to stderr: whether it reported the local forward listening, and every line that
/// is not progress, kept for the error message.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct SshLog {
    listening_line: String,
    listening: bool,
    text: String,
}

impl SshLog {
    pub(super) fn new(local_port: u16) -> SshLog {
        SshLog {
            listening_line: format!("debug1: Local forwarding listening on {LOCAL_ADDRESS} port {local_port}."),
            listening: false,
            text: String::new(),
        }
    }

    pub(super) fn push_line(&mut self, line: &str) {
        let line = line.trim();
        if line == self.listening_line {
            self.listening = true;
        }
        let lower = line.to_ascii_lowercase();
        if line.is_empty() || NOISE.iter().any(|noise| lower.starts_with(noise)) {
            return;
        }
        self.text.push_str(line);
        self.text.push('\n');
        if self.text.len() > TEXT_LIMIT {
            let cut = self.text.len() - TEXT_LIMIT;
            let cut = (cut..=self.text.len())
                .find(|&i| self.text.is_char_boundary(i))
                .unwrap_or(self.text.len());
            self.text.drain(..cut);
        }
    }

    /// Whether ssh has bound the local port itself.
    pub(super) fn listening(&self) -> bool {
        self.listening
    }

    pub(super) fn text(&self) -> &str {
        &self.text
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_listening_line_for_this_port_counts() {
        let cases = [
            ("debug1: Local forwarding listening on 127.0.0.1 port 40000.", true),
            ("debug1: Local forwarding listening on 127.0.0.1 port 40000.\r", true),
            ("debug1: Local forwarding listening on 127.0.0.1 port 4000.", false),
            ("debug1: Local forwarding listening on 127.0.0.1 port 400001.", false),
            ("debug1: Local forwarding listening on ::1 port 40000.", false),
            (
                "debug1: Local connections to 127.0.0.1:40000 forwarded to remote address db:5432",
                false,
            ),
            (
                "echo debug1: Local forwarding listening on 127.0.0.1 port 40000.",
                false,
            ),
        ];
        for (line, expected) in cases {
            let mut log = SshLog::new(40000);
            log.push_line(line);
            assert_eq!(log.listening(), expected, "{line:?}");
        }
    }

    #[test]
    fn progress_lines_are_left_out_of_the_text() {
        let mut log = SshLog::new(40000);
        for line in [
            "OpenSSH_10.6p1, LibreSSL 3.3.6",
            "debug1: Reading configuration data /tmp/config",
            "Warning: Permanently added 'bastion' (ED25519) to the list of known hosts.",
            "Authenticated to bastion ([127.0.0.1]:22) using \"publickey\".",
            "",
            "channel 2: open failed: administratively prohibited: open failed",
            "deploy@bastion: Permission denied (publickey).",
        ] {
            log.push_line(line);
        }
        assert_eq!(
            log.text(),
            "channel 2: open failed: administratively prohibited: open failed\n\
             deploy@bastion: Permission denied (publickey).\n"
        );
    }

    #[test]
    fn the_text_keeps_its_most_recent_part() {
        let mut log = SshLog::new(40000);
        for _ in 0..2000 {
            log.push_line("é a line that repeats until the log is full");
        }
        log.push_line("the last line");
        assert!(log.text().len() <= TEXT_LIMIT);
        assert!(log.text().ends_with("the last line\n"));
    }
}
