//! docs/SCHEMA.md against the code and against real reports.
//!
//! The rule ids of the document are the rule ids of the code, and every key
//! of a real audit, trace and seal report is named in the section that
//! describes it.

use no_peeking::model::RULES;
use no_peeking::util::TempDir;
use serde_json::Value;
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::process::Command;

fn schema() -> String {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("docs/SCHEMA.md");
    std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()))
}

/// The text of a `## N. title` section.
fn section<'a>(text: &'a str, title: &str, next: &str) -> &'a str {
    let start = text
        .find(&format!("\n## {title}"))
        .unwrap_or_else(|| panic!("docs/SCHEMA.md has no section {title}"));
    let len = text[start..]
        .find(&format!("\n## {next}"))
        .unwrap_or_else(|| panic!("docs/SCHEMA.md has no section {next}"));
    &text[start..start + len]
}

/// Names a section mentions: the words of its code spans, split at the
/// punctuation of key paths, and the keys of its JSON examples.
fn names(section: &str) -> BTreeSet<String> {
    let mut out = BTreeSet::new();
    let mut add = |text: &str| {
        for word in text.split(|c: char| !(c.is_ascii_alphanumeric() || c == '_')) {
            if !word.is_empty() {
                out.insert(word.to_string());
            }
        }
    };
    for (index, span) in section.split('`').enumerate() {
        if index % 2 == 1 {
            add(span);
        }
    }
    for line in section.lines() {
        // `"key": value` in an example.
        let mut rest = line;
        while let Some(start) = rest.find('"') {
            let after = &rest[start + 1..];
            let Some(end) = after.find('"') else { break };
            if after[end + 1..].trim_start().starts_with(':') {
                add(&after[..end]);
            }
            rest = &after[end + 1..];
        }
    }
    out
}

/// Every key of `value`, with the keys of `skip` left unopened.
fn keys(value: &Value, skip: &[&str], out: &mut BTreeSet<String>) {
    match value {
        Value::Object(map) => {
            for (key, inner) in map {
                out.insert(key.clone());
                if !skip.contains(&key.as_str()) {
                    keys(inner, skip, out);
                }
            }
        }
        Value::Array(items) => {
            for item in items {
                keys(item, skip, out);
            }
        }
        _ => {}
    }
}

fn run(args: &[&str], dir: &Path) -> Value {
    let out = Command::new(env!("CARGO_BIN_EXE_no-peeking"))
        .args(args)
        .current_dir(dir)
        .output()
        .expect("the binary runs");
    assert!(
        matches!(out.status.code(), Some(0) | Some(1)),
        "{args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    serde_json::from_slice(&out.stdout)
        .unwrap_or_else(|e| panic!("{args:?} did not print JSON: {e}"))
}

/// The workspace, patches and transcripts of the demo, under `dir`.
fn demo(dir: &Path) -> PathBuf {
    let work = dir.join("demo");
    let out = Command::new("sh")
        .arg(Path::new(env!("CARGO_MANIFEST_DIR")).join("examples/demo.sh"))
        .arg(&work)
        .env("NO_PEEKING", env!("CARGO_BIN_EXE_no-peeking"))
        .output()
        .expect("sh runs");
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    work
}

#[test]
fn the_documented_rules_are_the_rules_of_the_code() {
    let text = schema();
    let rules = section(&text, "2. Rules", "3. trace report");
    let documented: BTreeSet<String> = rules
        .lines()
        .filter_map(|line| line.strip_prefix("| `"))
        .filter_map(|rest| rest.split('`').next())
        .filter(|name| name.contains('.'))
        .map(str::to_string)
        .collect();
    let known: BTreeSet<String> = RULES.iter().map(|rule| rule.to_string()).collect();
    assert_eq!(RULES.len(), known.len(), "a rule is listed twice");
    let undocumented: Vec<&String> = known.difference(&documented).collect();
    let unknown: Vec<&String> = documented.difference(&known).collect();
    assert!(
        undocumented.is_empty() && unknown.is_empty(),
        "not in docs/SCHEMA.md: {undocumented:?}; not in model::RULES: {unknown:?}"
    );
}

#[test]
fn every_key_of_a_real_report_is_in_the_document() {
    let text = schema();
    let tmp = TempDir::new("schema").unwrap();
    let work = demo(tmp.path());

    // audit: fix, hidden tests and a cutoff, so that every channel reports.
    let audit = run(
        &[
            "audit",
            "--workspace",
            "task",
            "--fix",
            "fix.patch",
            "--tests",
            "tests.patch",
            "--cutoff",
            "2000-01-01",
            "--format",
            "json",
        ],
        &work,
    );
    assert!(audit["findings"].as_array().is_some_and(|f| !f.is_empty()));
    let section_1 = section(&text, "1. audit report", "2. Rules");
    let known = names(section_1);
    let mut found = BTreeSet::new();
    keys(&audit, &["stats"], &mut found);
    let missing: Vec<&String> = found.difference(&known).collect();
    assert!(
        missing.is_empty(),
        "audit keys not in section 1: {missing:?}"
    );
    for stat in audit["stats"].as_object().expect("stats").keys() {
        assert!(
            section_1.contains(&format!("`{stat}`")),
            "the counter {stat} is not in section 1"
        );
    }
    for finding in audit["findings"].as_array().expect("findings") {
        let rule = finding["rule"].as_str().expect("a rule");
        assert!(RULES.contains(&rule), "{rule}");
    }
    std::fs::write(work.join("audit.json"), audit.to_string()).unwrap();

    // trace: a run that copied the fix, with the workspace and the audit.
    let trace = run(
        &[
            "trace",
            "--transcript",
            "retrieved.jsonl",
            "--fix",
            "fix.patch",
            "--final-patch",
            "retrieved.patch",
            "--workspace",
            "task",
            "--audit",
            "audit.json",
            "--format",
            "json",
        ],
        &work,
    );
    assert_eq!(trace["verdict"], "retrieved");
    let known = names(section(&text, "3. trace report", "4. seal report"));
    let mut found = BTreeSet::new();
    keys(&trace, &[], &mut found);
    let missing: Vec<&String> = found.difference(&known).collect();
    assert!(
        missing.is_empty(),
        "trace keys not in section 3: {missing:?}"
    );

    // seal: a workspace with a local change, sealed with reset file times.
    std::fs::write(work.join("task/README.md"), b"# edited locally\n").unwrap();
    let seal = run(
        &[
            "seal",
            "--workspace",
            "task",
            "--out",
            "sealed-again",
            "--bundle",
            "again.bundle",
            "--fix",
            "fix.patch",
            "--reset-mtimes",
            "--format",
            "json",
        ],
        &work,
    );
    assert_eq!(seal["sealed"], true);
    assert_eq!(seal["local_changes"]["modified"][0], "README.md");
    let known = names(section(&text, "4. seal report", "5. Transcripts"));
    let mut found = BTreeSet::new();
    keys(&seal, &["audit"], &mut found);
    let missing: Vec<&String> = found.difference(&known).collect();
    assert!(
        missing.is_empty(),
        "seal keys not in section 4: {missing:?}"
    );
}
