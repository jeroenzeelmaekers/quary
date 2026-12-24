//! Runs the program with a command line it refuses.

#![allow(clippy::expect_used)]

use std::process::Command;

const PASSWORD: &str = "hunter2";

#[test]
fn a_refused_command_line_ends_with_status_2_and_the_usage_but_no_password() {
    for args in [
        &["postgres://app:hunter2@localhost:port/shop"][..],
        &["--url", "mysql://app:hunter2@localhost/shop"],
        &["host=localhost password=correct hunter2"],
        &["app:hunter2@tcp(localhost:3306)/shop?parseTime=true"],
        &["--password=hunter2"],
    ] {
        let ended = Command::new(env!("CARGO_BIN_EXE_quary"))
            .args(args)
            .env_remove("DATABASE_URL")
            .output()
            .expect("the quary binary runs");
        let said = format!(
            "{}{}",
            String::from_utf8_lossy(&ended.stdout),
            String::from_utf8_lossy(&ended.stderr)
        );
        assert!(!said.contains(PASSWORD), "{said}");
        assert_eq!(ended.status.code(), Some(2), "{said}");
        assert!(said.contains("usage: quary"), "{said}");
    }
}
