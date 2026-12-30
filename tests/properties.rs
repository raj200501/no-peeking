//! Property tests: the patch parser and applier against git's own diff
//! output, the invariants of line normalization, shell quoting against the
//! real shell and against the command parser, and parsers that must take any
//! input without failing.

use no_peeking::normalize::{line_hash, normalize_line};
use no_peeking::patch;
use no_peeking::shell;
use no_peeking::trace::transcript::{self, Format};
use no_peeking::util::{shell_quote, TempDir};
use proptest::prelude::*;
use serde_json::{json, Value};
use std::process::Command;

/// Lines a patch is made of, well-formed and not.
fn patch_line() -> impl Strategy<Value = String> {
    prop_oneof![
        Just("diff --git a/src/app.py b/src/app.py".to_string()),
        Just("diff --git a/a b b/a b".to_string()),
        Just("index 1234567..89abcde 100644".to_string()),
        Just("new file mode 100644".to_string()),
        Just("deleted file mode 100644".to_string()),
        Just("old mode 100644".to_string()),
        Just("new mode 100755".to_string()),
        Just("similarity index 90%".to_string()),
        Just("rename from src/app.py".to_string()),
        Just("rename to src/main.py".to_string()),
        Just("--- a/src/app.py".to_string()),
        Just("+++ b/src/app.py".to_string()),
        Just("--- /dev/null".to_string()),
        Just("+++ /dev/null".to_string()),
        Just("--- \"a/sp ace.py\"".to_string()),
        Just("@@ -1,3 +1,4 @@".to_string()),
        Just("@@ -0,0 +1 @@".to_string()),
        Just("@@ -3 +3 @@ def run():".to_string()),
        Just("@@ -99999999999999999999,1 +1,18446744073709551615 @@".to_string()),
        Just("@@ -1,0 +0,0 @@".to_string()),
        Just("@@ -a,b +c,d @@".to_string()),
        Just("@@".to_string()),
        Just("+added line".to_string()),
        Just("-removed line".to_string()),
        Just(" context line".to_string()),
        Just("+".to_string()),
        Just("-".to_string()),
        Just(" ".to_string()),
        Just("".to_string()),
        Just("\\ No newline at end of file".to_string()),
        Just("Binary files a/logo.png and b/logo.png differ".to_string()),
        Just("GIT binary patch".to_string()),
        Just("literal 12".to_string()),
        Just("From 0123456789abcdef0123456789abcdef01234567 Mon Sep 17 00:00:00 2001".to_string()),
        Just("Subject: [PATCH] Fix the parser".to_string()),
        Just("---".to_string()),
        Just("-- ".to_string()),
        "[ -~]{0,24}",
    ]
}

/// Keys the transcript adapters look for.
fn record_key() -> impl Strategy<Value = String> {
    prop_oneof![
        Just("type"),
        Just("role"),
        Just("content"),
        Just("tool_calls"),
        Just("function"),
        Just("arguments"),
        Just("name"),
        Just("input"),
        Just("id"),
        Just("tool_use_id"),
        Just("tool_call_id"),
        Just("text"),
        Just("action"),
        Just("observation"),
        Just("command"),
        Just("output"),
        Just("messages"),
        Just("trajectory"),
        Just("steps"),
        Just("path"),
        Just("old"),
        Just("new"),
        Just("url"),
        Just("query"),
        Just("thought"),
        Just("response"),
        Just("history"),
        Just("tool"),
    ]
    .prop_map(String::from)
}

/// JSON of any shape, with the words the adapters give a meaning to.
fn record_value() -> impl Strategy<Value = Value> {
    let word = prop_oneof![
        Just("user"),
        Just("assistant"),
        Just("tool"),
        Just("system"),
        Just("shell"),
        Just("bash"),
        Just("tool_use"),
        Just("tool_result"),
        Just("text"),
        Just("function"),
        Just("message"),
        Just("prompt"),
        Just("read"),
        Just("write"),
        Just("edit"),
        Just("fetch"),
        Just("{\"command\": \"git log\"}"),
        Just("{\"command\": 3}"),
        Just("{not json"),
    ]
    .prop_map(|text| Value::String(text.to_string()));
    let leaf = prop_oneof![
        Just(Value::Null),
        any::<bool>().prop_map(Value::Bool),
        any::<i64>().prop_map(|n| json!(n)),
        any::<f64>().prop_map(|n| json!(n)),
        "[a-z_ ]{0,8}".prop_map(Value::String),
        word,
    ];
    leaf.prop_recursive(4, 48, 6, |inner| {
        prop_oneof![
            proptest::collection::vec(inner.clone(), 0..5).prop_map(Value::Array),
            proptest::collection::vec((record_key(), inner), 0..6)
                .prop_map(|pairs| Value::Object(pairs.into_iter().collect())),
        ]
    })
}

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

/// 48 cases keep the suite quick. `PROPTEST_CASES=5000 cargo test --test
/// properties` runs a deeper search, and `scripts/property-sweep.sh` runs
/// the property tests under one seed after another.
fn cases() -> u32 {
    std::env::var("PROPTEST_CASES")
        .ok()
        .and_then(|value| value.parse().ok())
        .unwrap_or(48)
}

proptest! {
    #![proptest_config(ProptestConfig {
        cases: cases(),
        failure_persistence: None,
        ..ProptestConfig::default()
    })]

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

    /// Reports print commands for a reviewer to paste; the words in them go
    /// through `shell_quote`. The real shell must read each one back as the
    /// same word, and so must the tool's own command parser.
    #[test]
    fn quoted_words_are_read_back_by_the_shell_and_by_the_parser(
        words in proptest::collection::vec("(.|\\n){0,12}", 1..6),
    ) {
        let words: Vec<String> = words
            .into_iter()
            .map(|word| word.replace('\0', ""))
            .collect();
        let quoted: Vec<String> = words.iter().map(|word| shell_quote(word)).collect();

        let script = format!("printf '%s\\0' {}", quoted.join(" "));
        let out = Command::new("sh").arg("-c").arg(&script).output().unwrap();
        prop_assert!(out.status.success(), "{}", script);
        let mut printed: Vec<String> = out
            .stdout
            .split(|b| *b == 0)
            .map(|word| String::from_utf8_lossy(word).into_owned())
            .collect();
        prop_assert_eq!(printed.pop(), Some(String::new()));
        prop_assert_eq!(&printed, &words, "{}", script);

        let commands = shell::parse(&format!("prog {}", quoted.join(" ")));
        prop_assert_eq!(commands.len(), 1);
        prop_assert_eq!(commands[0].argv[0].as_str(), "prog");
        prop_assert_eq!(&commands[0].argv[1..], &words[..]);
    }

    /// The command parser is fed whatever an agent typed. It has no error
    /// path, so it must come back from any text.
    #[test]
    fn the_command_parser_takes_any_text(
        parts in proptest::collection::vec(
            prop_oneof![
                Just("git show origin/main:a.py".to_string()),
                Just("|".to_string()), Just("||".to_string()), Just("&&".to_string()),
                Just(";".to_string()), Just("&".to_string()), Just("(".to_string()),
                Just(")".to_string()), Just("$(".to_string()), Just("`".to_string()),
                Just("'".to_string()), Just("\"".to_string()), Just("\\".to_string()),
                Just("<<EOF".to_string()), Just("<<'EOF'".to_string()), Just("<<-EOF".to_string()),
                Just("EOF".to_string()), Just("\n".to_string()), Just(">".to_string()),
                Just(">>".to_string()), Just("2>&1".to_string()), Just("<".to_string()),
                Just("{".to_string()), Just("}".to_string()), Just("#".to_string()),
                Just("${VAR:-x}".to_string()), Just("A=b".to_string()), Just("<<<".to_string()),
                "(.|\\n){0,6}",
            ],
            0..24,
        ),
        spaced in any::<bool>(),
    ) {
        let text = parts.join(if spaced { " " } else { "" });
        let commands = shell::parse(&text);
        for command in &commands {
            prop_assert!(command.depth <= shell::MAX_DEPTH);
            prop_assert!(command.pipe_index <= commands.len());
            let _ = command.program();
        }
        // A command inside a substitution is reported once per level, so the
        // words reported are bounded by the text times the nesting it has.
        let levels = text.matches('(').count() + text.matches('`').count() + 1;
        let total: usize = commands
            .iter()
            .map(|c| c.argv.iter().map(String::len).sum::<usize>())
            .sum();
        prop_assert!(total <= text.len() * levels + 8, "{} words for {:?}", total, text);
    }

    /// A patch file comes from outside. Whatever it holds, parsing ends with
    /// a patch or an error, and a patch that parsed can be reversed and
    /// applied to any content without a failure of the program.
    #[test]
    fn the_patch_parser_takes_any_lines(
        lines in proptest::collection::vec(patch_line(), 0..40),
        pre in proptest::collection::vec("[ -~]{0,16}", 0..12),
        trailing_newline in any::<bool>(),
    ) {
        let mut text = lines.join("\n");
        if trailing_newline {
            text.push('\n');
        }
        if let Ok(parsed) = patch::parse(text.as_bytes()) {
            let pre = pre.join("\n").into_bytes();
            for file in &parsed.files {
                let _ = file.path();
                let _ = file.added().count();
                let _ = patch::apply(&pre, file);
                let _ = patch::apply(&pre, &file.reversed());
            }
        }
    }

    #[test]
    fn the_patch_parser_takes_any_bytes(bytes in proptest::collection::vec(any::<u8>(), 0..300)) {
        let _ = patch::parse(&bytes);
    }

    /// A transcript is somebody else's JSON. In every shape, and with the
    /// shape detected, loading ends with steps or an error.
    #[test]
    fn the_transcript_loader_takes_any_json(
        records in proptest::collection::vec(record_value(), 0..6),
        as_lines in any::<bool>(),
    ) {
        let text = if as_lines {
            records.iter().map(Value::to_string).collect::<Vec<_>>().join("\n")
        } else {
            Value::Array(records).to_string()
        };
        let _ = transcript::load(&text, None);
        for name in ["native", "chat", "blocks", "trajectory"] {
            let format = Format::parse(name).expect("a known shape");
            if let Ok((steps, _)) = transcript::load(&text, Some(format)) {
                for (position, step) in steps.iter().enumerate() {
                    prop_assert_eq!(step.index, position + 1);
                    let _ = step.action.summary();
                }
            }
        }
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
