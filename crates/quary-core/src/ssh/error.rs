use std::fmt;

/// The tunnel setting a value was refused for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SettingField {
    Host,
    Port,
    User,
    IdentityFile,
    JumpHost,
    RemoteHost,
    RemotePort,
    LocalSocket,
    ConfigFile,
}

impl SettingField {
    fn label(self) -> &'static str {
        match self {
            SettingField::Host => "SSH host",
            SettingField::Port => "SSH port",
            SettingField::User => "SSH user",
            SettingField::IdentityFile => "identity file",
            SettingField::JumpHost => "jump host",
            SettingField::RemoteHost => "database host",
            SettingField::RemotePort => "database port",
            SettingField::LocalSocket => "tunnel socket path",
            SettingField::ConfigFile => "ssh config file",
        }
    }
}

/// Why a tunnel could not be opened or kept open.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TunnelError {
    InvalidSetting {
        field: SettingField,
        reason: &'static str,
    },
    HostKeyUnknown,
    HostKeyChanged,
    PermissionDenied,
    SocketInUse,
    ConnectionRefused,
    /// The SSH server would not open the forward to the database host and port.
    ForwardRefused,
    HostNotFound,
    TimedOut,
    /// ssh exited for a reason not listed above; holds what it wrote to stderr.
    Exited(String),
    /// The system `ssh` could not be started or watched.
    Spawn(String),
    /// The tunnel was closed for good, as its workspace closed.
    Closed,
}

impl fmt::Display for TunnelError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            TunnelError::InvalidSetting { field, reason } => write!(f, "The {} {reason}.", field.label()),
            TunnelError::HostKeyUnknown => f.write_str(
                "The SSH server's host key is not known. Connect once with `ssh` in Terminal to check and save it.",
            ),
            TunnelError::HostKeyChanged => f.write_str(
                "The SSH server's host key has changed since it was saved in known_hosts. \
                 Check with the server's administrator before trusting the new key.",
            ),
            TunnelError::PermissionDenied => f.write_str(
                "The SSH server refused the login. Check the user and the identity file, \
                 and that the key is loaded in the SSH agent.",
            ),
            TunnelError::SocketInUse => f.write_str("The local socket for the SSH tunnel is already in use."),
            TunnelError::ForwardRefused => f.write_str(
                "The SSH server could not forward to the database. Check the database host and port as \
                 seen from the SSH host, and that the server allows TCP forwarding.",
            ),
            TunnelError::ConnectionRefused => {
                f.write_str("The SSH server refused the connection. Check the SSH host and port.")
            }
            TunnelError::HostNotFound => f.write_str("The SSH host name could not be found."),
            TunnelError::TimedOut => f.write_str("The SSH tunnel did not open in time."),
            TunnelError::Exited(message) if message.is_empty() => f.write_str("ssh exited without a message."),
            TunnelError::Exited(message) => write!(f, "ssh failed: {message}"),
            TunnelError::Spawn(message) => write!(f, "Could not start ssh: {message}"),
            TunnelError::Closed => f.write_str("The SSH tunnel was closed."),
        }
    }
}

impl std::error::Error for TunnelError {}

const STDERR_NOISE: [&str; 1] = ["warning: permanently added"];

/// Turns what ssh wrote to stderr before it exited into the error to show.
pub fn classify_stderr(stderr: &str) -> TunnelError {
    let lower = stderr.to_ascii_lowercase();
    let has = |needles: &[&str]| needles.iter().any(|needle| lower.contains(needle));
    if has(&[
        "remote host identification has changed",
        "host key for",
        "differs from the key",
    ]) {
        TunnelError::HostKeyChanged
    } else if has(&["host key verification failed", "host key is known for"]) {
        TunnelError::HostKeyUnknown
    } else if has(&[
        "address already in use",
        "could not request local forwarding",
        "cannot listen to port",
    ]) {
        TunnelError::SocketInUse
    } else if has(&["permission denied", "too many authentication failures"]) {
        TunnelError::PermissionDenied
    } else if has(&["open failed", "administratively prohibited"]) {
        TunnelError::ForwardRefused
    } else if has(&["connection refused"]) {
        TunnelError::ConnectionRefused
    } else if has(&[
        "could not resolve hostname",
        "nodename nor servname",
        "name or service not known",
    ]) {
        TunnelError::HostNotFound
    } else if has(&["timed out", "timeout"]) {
        TunnelError::TimedOut
    } else {
        TunnelError::Exited(meaningful_lines(stderr))
    }
}

fn meaningful_lines(stderr: &str) -> String {
    stderr
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .filter(|line| {
            let lower = line.to_ascii_lowercase();
            !STDERR_NOISE.iter().any(|noise| lower.starts_with(noise))
        })
        .collect::<Vec<_>>()
        .join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stderr_is_classified() {
        let cases = [
            ("Host key verification failed.\r\n", TunnelError::HostKeyUnknown),
            (
                "No ED25519 host key is known for localhost and you have requested strict checking.\n\
                 Host key verification failed.\n",
                TunnelError::HostKeyUnknown,
            ),
            (
                "@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@\n\
                 @    WARNING: REMOTE HOST IDENTIFICATION HAS CHANGED!     @\n\
                 Host key verification failed.\n",
                TunnelError::HostKeyChanged,
            ),
            (
                "deploy@bastion: Permission denied (publickey).\n",
                TunnelError::PermissionDenied,
            ),
            (
                "Received disconnect from 10.0.0.1 port 22:2: Too many authentication failures\n",
                TunnelError::PermissionDenied,
            ),
            (
                "bind [127.0.0.1]:40000: Address already in use\n\
                 channel_setup_fwd_listener_tcpip: cannot listen to port: 40000\n\
                 Could not request local forwarding.\n",
                TunnelError::SocketInUse,
            ),
            (
                "ssh: connect to host bastion port 22: Connection refused\n",
                TunnelError::ConnectionRefused,
            ),
            (
                "channel 2: open failed: administratively prohibited: open failed\n",
                TunnelError::ForwardRefused,
            ),
            (
                "channel 2: open failed: connect failed: Connection refused\n",
                TunnelError::ForwardRefused,
            ),
            (
                "ssh: connect to host 10.255.0.1 port 22: Operation timed out\n",
                TunnelError::TimedOut,
            ),
            (
                "ssh: connect to host 10.255.0.1 port 22: Connection timed out\n",
                TunnelError::TimedOut,
            ),
            (
                "ssh: Could not resolve hostname nowhere.invalid: nodename nor servname provided, or not known\n",
                TunnelError::HostNotFound,
            ),
            (
                "ssh: Could not resolve hostname nowhere.invalid: Name or service not known\n",
                TunnelError::HostNotFound,
            ),
            (
                "Warning: Permanently added 'bastion' (ED25519) to the list of known hosts.\n\
                 kex_exchange_identification: Connection closed by remote host\n",
                TunnelError::Exited("kex_exchange_identification: Connection closed by remote host".into()),
            ),
            ("", TunnelError::Exited(String::new())),
            ("  \n\n", TunnelError::Exited(String::new())),
        ];
        for (stderr, expected) in cases {
            assert_eq!(classify_stderr(stderr), expected, "{stderr:?}");
        }
    }

    #[test]
    fn errors_read_as_sentences() {
        let cases = [
            (
                TunnelError::InvalidSetting {
                    field: SettingField::JumpHost,
                    reason: "is empty",
                },
                "The jump host is empty.",
            ),
            (
                TunnelError::SocketInUse,
                "The local socket for the SSH tunnel is already in use.",
            ),
            (TunnelError::Exited(String::new()), "ssh exited without a message."),
            (TunnelError::Exited("boom".into()), "ssh failed: boom"),
            (
                TunnelError::Spawn("No such file".into()),
                "Could not start ssh: No such file",
            ),
            (TunnelError::Closed, "The SSH tunnel was closed."),
        ];
        for (error, expected) in cases {
            assert_eq!(error.to_string(), expected);
        }
    }
}
