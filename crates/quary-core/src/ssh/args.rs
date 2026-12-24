use std::ffi::{OsStr, OsString};
use std::path::Path;

use super::error::{SettingField, TunnelError};
use crate::connection::SshSettings;

/// The longest socket path a Unix socket address holds on macOS, less its terminating NUL.
pub const MAX_SOCKET_PATH: usize = 103;

const KEEPALIVE_SECONDS: u32 = 15;
const KEEPALIVE_MISSES: u32 = 3;
const CONNECT_TIMEOUT_SECONDS: u32 = 10;

/// What a tunnel forwards: the local Unix socket ssh listens on and the database it reaches from the SSH host.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Forward<'a> {
    pub local_socket: &'a Path,
    pub remote_host: &'a str,
    pub remote_port: u16,
}

/// The arguments after the program name for `ssh -N -L`, each value its own element.
///
/// Every value from the settings is checked first, so none of them can be read as an ssh option.
/// The log level is fixed because a quieter one in the user's config hides why a forward was refused.
pub fn ssh_arguments(
    settings: &SshSettings,
    forward: &Forward<'_>,
    config_file: Option<&Path>,
) -> Result<Vec<OsString>, TunnelError> {
    let host = checked_word(SettingField::Host, &settings.host)?;
    let local_socket = checked_socket(forward.local_socket)?;
    let remote_port = checked_port(SettingField::RemotePort, forward.remote_port)?;
    let remote_host = forward_host(forward.remote_host)?;

    let mut args: Vec<OsString> = vec!["-N".into()];
    for option in [
        "BatchMode=yes".to_string(),
        "ExitOnForwardFailure=yes".to_string(),
        "StreamLocalBindUnlink=yes".to_string(),
        format!("ServerAliveInterval={KEEPALIVE_SECONDS}"),
        format!("ServerAliveCountMax={KEEPALIVE_MISSES}"),
        format!("ConnectTimeout={CONNECT_TIMEOUT_SECONDS}"),
        "LogLevel=INFO".to_string(),
    ] {
        args.push("-o".into());
        args.push(option.into());
    }
    if let Some(file) = config_file {
        args.push("-F".into());
        args.push(checked_path(SettingField::ConfigFile, file)?.to_owned());
    }
    args.push("-L".into());
    args.push(format!("{local_socket}:{remote_host}:{remote_port}").into());
    if let Some(port) = settings.port {
        args.push("-p".into());
        args.push(checked_port(SettingField::Port, port)?.to_string().into());
    }
    if let Some(user) = &settings.user {
        args.push("-l".into());
        args.push(checked_word(SettingField::User, user)?.into());
    }
    if let Some(identity) = &settings.identity_file {
        args.push("-i".into());
        args.push(checked_path(SettingField::IdentityFile, identity)?.to_owned());
    }
    if let Some(jump) = &settings.jump_host {
        for hop in jump.split(',') {
            checked_word(SettingField::JumpHost, hop)?;
        }
        args.push("-J".into());
        args.push(jump.into());
    }
    args.push("--".into());
    args.push(host.into());
    Ok(args)
}

fn invalid(field: SettingField, reason: &'static str) -> TunnelError {
    TunnelError::InvalidSetting { field, reason }
}

fn checked_word(field: SettingField, value: &str) -> Result<&str, TunnelError> {
    if value.is_empty() {
        return Err(invalid(field, "is empty"));
    }
    if value.starts_with('-') {
        return Err(invalid(field, "may not begin with '-'"));
    }
    if value.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return Err(invalid(field, "may not contain spaces or control characters"));
    }
    Ok(value)
}

fn checked_port(field: SettingField, port: u16) -> Result<u16, TunnelError> {
    if port == 0 {
        return Err(invalid(field, "may not be 0"));
    }
    Ok(port)
}

fn checked_path(field: SettingField, path: &Path) -> Result<&OsStr, TunnelError> {
    let bytes = path.as_os_str().as_encoded_bytes();
    if bytes.is_empty() {
        return Err(invalid(field, "is empty"));
    }
    if bytes.starts_with(b"-") {
        return Err(invalid(field, "may not begin with '-'"));
    }
    if bytes.iter().any(|b| b.is_ascii_control()) {
        return Err(invalid(field, "may not contain control characters"));
    }
    Ok(path.as_os_str())
}

fn checked_socket(path: &Path) -> Result<&str, TunnelError> {
    let field = SettingField::LocalSocket;
    let Some(text) = path.to_str() else {
        return Err(invalid(field, "is not valid UTF-8"));
    };
    if !path.is_absolute() {
        return Err(invalid(field, "is not an absolute path"));
    }
    if text.len() > MAX_SOCKET_PATH {
        return Err(invalid(field, "is too long for a Unix socket"));
    }
    if text.chars().any(|c| c == ':' || c.is_whitespace() || c.is_control()) {
        return Err(invalid(field, "may not contain ':', spaces or control characters"));
    }
    Ok(text)
}

fn forward_host(value: &str) -> Result<String, TunnelError> {
    let field = SettingField::RemoteHost;
    let bare = value
        .strip_prefix('[')
        .and_then(|rest| rest.strip_suffix(']'))
        .unwrap_or(value);
    checked_word(field, bare)?;
    if bare.contains(['[', ']', '/']) {
        return Err(invalid(field, "may not contain '[', ']' or '/'"));
    }
    if bare.contains(':') {
        let (address, zone) = bare.split_once('%').unwrap_or((bare, ""));
        let address_ok = address.chars().all(|c| c.is_ascii_hexdigit() || matches!(c, ':' | '.'));
        if !address_ok || !zone.chars().all(|c| c.is_ascii_alphanumeric()) {
            return Err(invalid(field, "has a ':' but is not an IPv6 address"));
        }
        Ok(format!("[{bare}]"))
    } else {
        Ok(bare.to_string())
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::*;

    fn settings(host: &str) -> SshSettings {
        SshSettings {
            host: host.into(),
            ..SshSettings::default()
        }
    }

    const SOCKET: &str = "/tmp/quary-tunnel-1/.s.PGSQL.5432";

    fn forward(remote_host: &str) -> Forward<'_> {
        Forward {
            local_socket: Path::new(SOCKET),
            remote_host,
            remote_port: 5432,
        }
    }

    fn strings(args: &[OsString]) -> Vec<String> {
        args.iter().map(|a| a.to_string_lossy().into_owned()).collect()
    }

    const FIXED: [&str; 15] = [
        "-N",
        "-o",
        "BatchMode=yes",
        "-o",
        "ExitOnForwardFailure=yes",
        "-o",
        "StreamLocalBindUnlink=yes",
        "-o",
        "ServerAliveInterval=15",
        "-o",
        "ServerAliveCountMax=3",
        "-o",
        "ConnectTimeout=10",
        "-o",
        "LogLevel=INFO",
    ];

    #[test]
    fn minimal_settings_forward_to_the_host_after_a_double_dash() {
        let args = ssh_arguments(&settings("bastion"), &forward("db.internal"), None).unwrap();
        let mut expected: Vec<&str> = FIXED.to_vec();
        expected.extend([
            "-L",
            "/tmp/quary-tunnel-1/.s.PGSQL.5432:db.internal:5432",
            "--",
            "bastion",
        ]);
        assert_eq!(strings(&args), expected);
    }

    #[test]
    fn every_setting_is_its_own_argument() {
        let full = SshSettings {
            host: "bastion.example.com".into(),
            port: Some(2222),
            user: Some("deploy".into()),
            identity_file: Some(PathBuf::from("~/.ssh/id with space")),
            jump_host: Some("jump1,admin@jump2:2200".into()),
            ..SshSettings::default()
        };
        let args = ssh_arguments(&full, &forward("localhost"), Some(Path::new("/tmp/test config"))).unwrap();
        let mut expected: Vec<&str> = FIXED.to_vec();
        expected.extend([
            "-F",
            "/tmp/test config",
            "-L",
            "/tmp/quary-tunnel-1/.s.PGSQL.5432:localhost:5432",
            "-p",
            "2222",
            "-l",
            "deploy",
            "-i",
            "~/.ssh/id with space",
            "-J",
            "jump1,admin@jump2:2200",
            "--",
            "bastion.example.com",
        ]);
        assert_eq!(strings(&args), expected);
    }

    #[test]
    fn ipv6_remote_hosts_are_bracketed_once() {
        for (remote, spec) in [
            ("::1", "[::1]:5432"),
            ("[::1]", "[::1]:5432"),
            ("fe80::1%en0", "[fe80::1%en0]:5432"),
            ("10.0.0.5", "10.0.0.5:5432"),
        ] {
            let args = strings(&ssh_arguments(&settings("h"), &forward(remote), None).unwrap());
            assert!(args.contains(&format!("{SOCKET}:{spec}")), "{remote}: {args:?}");
        }
    }

    #[test]
    fn hostile_values_are_refused() {
        let with = |edit: fn(&mut SshSettings)| {
            let mut s = settings("bastion");
            edit(&mut s);
            s
        };
        let cases: Vec<(SshSettings, &str, SettingField)> = vec![
            (settings(""), "db", SettingField::Host),
            (settings("-oProxyCommand=touch /tmp/pwned"), "db", SettingField::Host),
            (settings("bastion -oProxyCommand=x"), "db", SettingField::Host),
            (settings("bastion\n"), "db", SettingField::Host),
            (settings("bastion"), "", SettingField::RemoteHost),
            (settings("bastion"), "-db", SettingField::RemoteHost),
            (settings("bastion"), "db:5432:evil", SettingField::RemoteHost),
            (settings("bastion"), "/tmp/socket", SettingField::RemoteHost),
            (settings("bastion"), "db name", SettingField::RemoteHost),
            (settings("bastion"), "[db]x", SettingField::RemoteHost),
            (
                with(|s| s.user = Some("-oProxyCommand=x".into())),
                "db",
                SettingField::User,
            ),
            (with(|s| s.user = Some(String::new())), "db", SettingField::User),
            (with(|s| s.user = Some("a b".into())), "db", SettingField::User),
            (with(|s| s.port = Some(0)), "db", SettingField::Port),
            (
                with(|s| s.identity_file = Some(PathBuf::from("-oProxyCommand=x"))),
                "db",
                SettingField::IdentityFile,
            ),
            (
                with(|s| s.identity_file = Some(PathBuf::new())),
                "db",
                SettingField::IdentityFile,
            ),
            (
                with(|s| s.identity_file = Some(PathBuf::from("key\nHost *"))),
                "db",
                SettingField::IdentityFile,
            ),
            (
                with(|s| s.jump_host = Some("-oProxyCommand=x".into())),
                "db",
                SettingField::JumpHost,
            ),
            (
                with(|s| s.jump_host = Some("ok,-oProxyCommand=x".into())),
                "db",
                SettingField::JumpHost,
            ),
            (
                with(|s| s.jump_host = Some("ok,,other".into())),
                "db",
                SettingField::JumpHost,
            ),
            (with(|s| s.jump_host = Some("a b".into())), "db", SettingField::JumpHost),
        ];
        for (settings, remote, field) in cases {
            let outcome = ssh_arguments(&settings, &forward(remote), None);
            assert!(
                matches!(&outcome, Err(TunnelError::InvalidSetting { field: got, .. }) if *got == field),
                "{settings:?} / {remote:?}: {outcome:?}"
            );
        }
    }

    #[test]
    fn bad_ports_sockets_and_config_files_are_refused() {
        let long = format!("/tmp/{}/.s.PGSQL.5432", "x".repeat(100));
        let sockets = [
            "relative/.s.PGSQL.5432",
            "/tmp/a:b/.s.PGSQL.5432",
            "/tmp/a b/.s.PGSQL.5432",
            "/tmp/a\nb/.s.PGSQL.5432",
            long.as_str(),
        ];
        let mut cases: Vec<(Result<Vec<OsString>, TunnelError>, SettingField)> = sockets
            .iter()
            .map(|socket| {
                let forward = Forward {
                    local_socket: Path::new(socket),
                    ..forward("db")
                };
                (ssh_arguments(&settings("h"), &forward, None), SettingField::LocalSocket)
            })
            .collect();
        let zero_remote = Forward {
            remote_port: 0,
            ..forward("db")
        };
        cases.push((
            ssh_arguments(&settings("h"), &zero_remote, None),
            SettingField::RemotePort,
        ));
        cases.push((
            ssh_arguments(&settings("h"), &forward("db"), Some(Path::new("-config"))),
            SettingField::ConfigFile,
        ));
        for (outcome, field) in cases {
            assert!(
                matches!(outcome, Err(TunnelError::InvalidSetting { field: got, .. }) if got == field),
                "{field:?}: {outcome:?}"
            );
        }
    }

    #[test]
    fn a_refused_value_never_reaches_the_arguments() {
        let err = ssh_arguments(&settings("-oProxyCommand=x"), &forward("db"), None).unwrap_err();
        assert_eq!(err.to_string(), "The SSH host may not begin with '-'.");
    }
}
