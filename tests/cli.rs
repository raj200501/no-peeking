//! The command line as a whole, apart from what one command does.

use std::process::Command;

/// `no-peeking ... | head` closes the pipe while the tool may still be
/// writing. That is not an error of the tool: no panic, and the exit status
/// is still the one the result calls for.
#[test]
fn a_reader_that_goes_away_is_not_a_crash() {
    // The reader is gone before the tool writes its first byte.
    let script = r#"{ sleep 0.3; "$0" "$@"; echo "status=$?" >&2; } | true"#;
    for args in [["--help"], ["--version"]] {
        let out = Command::new("sh")
            .arg("-c")
            .arg(script)
            .arg(env!("CARGO_BIN_EXE_no-peeking"))
            .args(args)
            .output()
            .expect("sh runs");
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(!stderr.contains("panicked"), "{args:?}: {stderr}");
        assert!(stderr.contains("status=0"), "{args:?}: {stderr}");
    }
}

/// `no-peeking audit --help` is what a reader types first.
#[test]
fn help_after_a_command_prints_the_usage() {
    for args in [
        vec!["audit", "--help"],
        vec!["trace", "-h"],
        vec!["seal", "--help"],
        vec!["bench", "--help"],
        vec!["bench", "scale", "--help"],
        vec!["audit", "--workspace", "nowhere", "--help"],
    ] {
        let out = Command::new(env!("CARGO_BIN_EXE_no-peeking"))
            .args(&args)
            .output()
            .expect("the binary runs");
        let stdout = String::from_utf8_lossy(&out.stdout);
        assert_eq!(out.status.code(), Some(0), "{args:?}: {out:?}");
        assert!(
            stdout.contains("no-peeking audit --workspace") && stdout.contains("no-peeking seal"),
            "{args:?}: {stdout}"
        );
        assert!(out.stderr.is_empty(), "{args:?}: {out:?}");
    }
}
