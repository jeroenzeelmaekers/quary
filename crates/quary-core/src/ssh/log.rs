const TEXT_LIMIT: usize = 16 * 1024;
const NOISE: [&str; 3] = ["debug", "openssh_", "warning: permanently added"];

/// What ssh wrote to stderr, kept for the error message.
///
/// Nothing here decides whether the tunnel is ready: the SSH server's banner reaches stderr too.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(super) struct SshLog {
    text: String,
    refused_forwards: usize,
}

impl SshLog {
    pub(super) fn push_line(&mut self, line: &str) {
        let line = line.trim();
        let lower = line.to_ascii_lowercase();
        if line.is_empty() || NOISE.iter().any(|noise| lower.starts_with(noise)) {
            return;
        }
        if lower.contains("open failed") {
            self.refused_forwards += 1;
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

    pub(super) fn text(&self) -> &str {
        &self.text
    }

    /// How many connections the server has refused to forward so far.
    pub(super) fn refused_forwards(&self) -> usize {
        self.refused_forwards
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn progress_lines_are_left_out_of_the_text() {
        let mut log = SshLog::default();
        for line in [
            "OpenSSH_10.6p1, LibreSSL 3.3.6",
            "debug1: Reading configuration data /tmp/config",
            "Warning: Permanently added 'bastion' (ED25519) to the list of known hosts.",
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
    fn refused_forwards_are_counted_past_the_text_limit() {
        let mut log = SshLog::default();
        log.push_line("deploy@bastion: Permission denied (publickey).");
        assert_eq!(log.refused_forwards(), 0);
        log.push_line("channel 2: open failed: connect failed: Permission denied");
        assert_eq!(log.refused_forwards(), 1);
        for _ in 0..1000 {
            log.push_line("channel 2: open failed: connect failed: Connection refused");
        }
        assert_eq!(log.refused_forwards(), 1001);
    }

    #[test]
    fn the_text_keeps_its_most_recent_part() {
        let mut log = SshLog::default();
        for _ in 0..2000 {
            log.push_line("é a line that repeats until the log is full");
        }
        log.push_line("the last line");
        assert!(log.text().len() <= TEXT_LIMIT);
        assert!(log.text().ends_with("the last line\n"));
    }
}
