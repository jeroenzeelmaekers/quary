//! Runs the program with a command line it refuses.

#![allow(clippy::expect_used)]

use std::io::Read;
use std::path::PathBuf;
use std::process::{Child, Command, ExitStatus, Stdio};
use std::time::{Duration, Instant};

const PASSWORD: &str = "hunter2";
const LIMIT: Duration = Duration::from_secs(20);

/// An empty home folder, so a program that starts after all finds none of the user's files.
struct Home(PathBuf);

impl Home {
    fn new() -> Home {
        let path = std::env::temp_dir().join(format!("quary-launch-home-{}", std::process::id()));
        std::fs::create_dir_all(&path).expect("the folder is made");
        Home(path)
    }
}

impl Drop for Home {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// How the program ended, or a failure when it is still running after [`LIMIT`], which stops it.
fn ended(child: &mut Child) -> ExitStatus {
    let started = Instant::now();
    loop {
        if let Some(status) = child.try_wait().expect("the program can be waited for") {
            return status;
        }
        if started.elapsed() > LIMIT {
            let _ = child.kill();
            let _ = child.wait();
            panic!("the program was still running after {LIMIT:?}");
        }
        std::thread::sleep(Duration::from_millis(20));
    }
}

#[test]
fn a_refused_command_line_ends_with_status_2_and_the_usage_but_no_password() {
    let home = Home::new();
    for args in [
        &["postgres://app:hunter2@localhost:port/shop"][..],
        &["postgres://app:hunter2@localhost/shop?schema=public"],
        &["--url", "mysql://app:hunter2@localhost/shop?schema=public"],
        &["host=localhost password=correct hunter2"],
        &["app:hunter2@tcp(localhost:3306)/shop?parseTime=true"],
        &["--password=hunter2"],
    ] {
        let mut child = Command::new(env!("CARGO_BIN_EXE_quary"))
            .args(args)
            .env_remove("DATABASE_URL")
            .env("HOME", &home.0)
            .env("RUNE_DIRS_ROOT", &home.0)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .expect("the quary binary runs");
        let status = ended(&mut child);
        let mut said = String::new();
        let (mut out, mut err) = (child.stdout.take(), child.stderr.take());
        if let (Some(out), Some(err)) = (&mut out, &mut err) {
            out.read_to_string(&mut said).expect("the output is text");
            err.read_to_string(&mut said).expect("the errors are text");
        }
        assert!(!said.contains(PASSWORD), "{said}");
        assert_eq!(status.code(), Some(2), "{said}");
        assert!(said.contains("usage: quary"), "{said}");
    }
}
