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
