//! Property tests: the patch parser and applier against git's own diff
//! output, and the invariants of line normalization.

use no_peeking::normalize::{line_hash, normalize_line};
use no_peeking::patch;
use no_peeking::util::TempDir;
use proptest::prelude::*;
use std::process::Command;

fn lines_strategy() -> impl Strategy<Value = Vec<String>> {
    let line = prop_oneof![
        Just("alpha".to_string()),
        Just("beta = 1".to_string()),
        Just("    return value".to_string()),
        Just("".to_string()),
        Just("}".to_string()),
        Just("if ready:".to_string()),
        "[a-z ]{0,12}",
    ];
    proptest::collection::vec(line, 0..40)
}

fn join(lines: &[String], trailing_newline: bool) -> Vec<u8> {
    let mut text = lines.join("\n");
    if trailing_newline && !lines.is_empty() {
        text.push('\n');
    }
    text.into_bytes()
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(48))]

    #[test]
    fn applying_a_git_diff_reproduces_the_new_file(
        old in lines_strategy(),
        new in lines_strategy(),
        old_nl in any::<bool>(),
        new_nl in any::<bool>(),
    ) {
        let old = join(&old, old_nl);
        let new = join(&new, new_nl);
        prop_assume!(old != new);
        let tmp = TempDir::new("prop").unwrap();
        std::fs::write(tmp.path().join("old.txt"), &old).unwrap();
        std::fs::write(tmp.path().join("new.txt"), &new).unwrap();
        let out = Command::new("git")
            .current_dir(tmp.path())
            .args(["diff", "--no-index", "--no-color", "old.txt", "new.txt"])
            .output()
            .unwrap();
        let parsed = patch::parse(&out.stdout).unwrap();
        prop_assert_eq!(parsed.files.len(), 1);
        let applied = patch::apply(&old, &parsed.files[0]).unwrap();
        prop_assert!(applied.exact);
        prop_assert_eq!(applied.content, new);
    }

    #[test]
    fn normalization_is_idempotent_and_ignores_layout(text in "[ \\ta-z=()]{0,40}") {
        let once = normalize_line(&text);
        prop_assert_eq!(normalize_line(&once), once.clone());
        let padded = format!("  \t{}  \r", text.replace(' ', "   "));
        prop_assert_eq!(normalize_line(&padded), once.clone());
        prop_assert_eq!(line_hash(&normalize_line(&padded)), line_hash(&once));
    }
}
