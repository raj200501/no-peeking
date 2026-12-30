//! The README quotes the output of the demo and rows of the committed
//! benchmark results. These tests fail when a quote and its source differ.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

fn root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

fn read(path: &Path) -> String {
    std::fs::read_to_string(path).unwrap_or_else(|e| panic!("{}: {e}", path.display()))
}

/// The text between `<!-- NAME:begin -->` and `<!-- NAME:end -->`.
fn block<'a>(text: &'a str, name: &str) -> &'a str {
    let begin = format!("<!-- {name}:begin -->");
    let end = format!("<!-- {name}:end -->");
    let start = text
        .find(&begin)
        .unwrap_or_else(|| panic!("the document has no {begin}"))
        + begin.len();
    let len = text[start..]
        .find(&end)
        .unwrap_or_else(|| panic!("the document has no {end}"));
    &text[start..start + len]
}

/// Output lines wider than the README view are folded there: a line that
/// ends in ` \` goes on in the next line, after that line's indentation.
fn unfold<'a>(lines: impl Iterator<Item = &'a str>) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let mut open = false;
    for line in lines {
        let (text, more) = match line.strip_suffix(" \\") {
            Some(text) => (text, true),
            None => (line, false),
        };
        match out.last_mut() {
            Some(last) if open => {
                last.push(' ');
                last.push_str(text.trim_start());
            }
            _ => out.push(text.to_string()),
        }
        open = more;
    }
    out
}

/// The size of the bundle file depends on how the installed git packs it;
/// everything else in the demo output is fixed by the demo's inputs.
fn mask_bundle_size(line: &str) -> String {
    if line.contains("history bundle") {
        if let (Some(open), Some(end)) = (line.find('('), line.find(" bytes")) {
            if open < end {
                return format!("{}N{}", &line[..=open], &line[end..]);
            }
        }
    }
    line.to_string()
}

#[test]
fn the_quickstart_output_is_what_the_demo_prints() {
    let root = root();
    let work = std::env::temp_dir().join(format!("no-peeking-readme-{}", std::process::id()));
    let started = Instant::now();
    let out = Command::new("sh")
        .arg(root.join("examples/demo.sh"))
        .arg(&work)
        .env("NO_PEEKING", env!("CARGO_BIN_EXE_no-peeking"))
        .output()
        .expect("sh runs");
    let elapsed = started.elapsed();
    let _ = std::fs::remove_dir_all(&work);
    let printed = String::from_utf8_lossy(&out.stdout).into_owned();
    assert!(
        out.status.success(),
        "{printed}\n{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(
        elapsed < Duration::from_secs(60),
        "the demo took {elapsed:?}; the README calls it a 60-second quickstart"
    );

    let readme = read(&root.join("README.md"));
    let quoted: Vec<String> = unfold(
        block(&readme, "demo")
            .trim()
            .lines()
            .filter(|line| !line.starts_with("```")),
    )
    .iter()
    .map(|line| mask_bundle_size(line))
    .collect();
    let printed: Vec<String> = printed.trim().lines().map(mask_bundle_size).collect();
    for (number, (have, want)) in quoted.iter().zip(&printed).enumerate() {
        assert_eq!(
            have,
            want,
            "line {} of the demo output differs from the README",
            number + 1
        );
    }
    assert_eq!(
        quoted.len(),
        printed.len(),
        "the README quotes {} lines, the demo prints {}",
        quoted.len(),
        printed.len()
    );
}

/// The first screen shows one example. It is cut from the quickstart
/// output, which the test above compares with a real run; `...` stands for
/// the lines left out.
#[test]
fn the_example_at_the_top_is_cut_from_the_quickstart_output() {
    let readme = read(&root().join("README.md"));
    let lines = |name: &str| -> Vec<String> {
        unfold(
            block(&readme, name)
                .trim()
                .lines()
                .filter(|line| !line.starts_with("```")),
        )
    };
    let demo = lines("demo");
    let mut at = 0;
    let mut quoted = 0;
    for line in lines("example") {
        if line == "..." {
            continue;
        }
        match demo[at..].iter().position(|have| *have == line) {
            Some(found) => at += found + 1,
            None => panic!("not in the quickstart output after its line {at}: {line}"),
        }
        quoted += 1;
    }
    assert!(quoted >= 5, "the example quotes {quoted} lines");
    let first_section = readme.find("\n## ").expect("a section heading");
    let example = readme.find("<!-- example:begin -->").expect("the example");
    assert!(
        example < first_section,
        "the example belongs above the first section heading"
    );
}

#[test]
fn folded_lines_are_read_back_whole() {
    let folded = [
        "  location: blob 1f70ef91 (tests/test_leap_years.py), \\",
        "      reachable from refs, \\",
        "      not from HEAD",
        "  verify:   git -C task cat-file -p 1f70ef91",
        "",
        "a path that ends in a\\",
    ];
    assert_eq!(
        unfold(folded.into_iter()),
        [
            "  location: blob 1f70ef91 (tests/test_leap_years.py), reachable from refs, not from HEAD",
            "  verify:   git -C task cat-file -p 1f70ef91",
            "",
            "a path that ends in a\\",
        ]
    );
}

#[test]
fn the_bundle_size_is_the_only_thing_masked() {
    assert_eq!(
        mask_bundle_size("  history bundle  history.bundle (3129 bytes, 4 refs)"),
        "  history bundle  history.bundle (N bytes, 4 refs)"
    );
    assert_eq!(
        mask_bundle_size("  copied     7 files (2191 bytes), 0 links, 2 directories"),
        "  copied     7 files (2191 bytes), 0 links, 2 directories"
    );
}

#[test]
fn benchmark_tables_are_rows_of_the_committed_results() {
    let root = root();
    let readme = read(&root.join("README.md"));
    for (name, least) in [
        ("envs.md", 9),
        ("transcripts.md", 17),
        ("heldout.md", 16),
        ("scale.md", 17),
        ("repos.md", 8),
    ] {
        let results = read(&root.join("bench/results").join(name));
        let known: HashSet<&str> = results.lines().map(str::trim_end).collect();
        let quoted: Vec<&str> = block(&readme, &format!("results:{name}"))
            .lines()
            .map(str::trim_end)
            .filter(|line| !line.is_empty())
            .collect();
        for line in &quoted {
            assert!(
                known.contains(line),
                "README.md quotes a line that is not in bench/results/{name}:\n{line}"
            );
        }
        assert!(
            quoted.len() >= least,
            "README.md quotes {} lines of {name}, expected at least {least}",
            quoted.len()
        );
        assert!(
            quoted.iter().any(|line| line.starts_with("Measured ")),
            "the quote of {name} carries no date and hardware line"
        );
    }
}

#[test]
fn corpus_sizes_in_the_readme_are_those_of_the_results() {
    let root = root();
    let readme = read(&root.join("README.md"));
    let count = |name: &str| -> usize {
        let text = read(&root.join("bench/results").join(name));
        let rows: serde_json::Value = serde_json::from_str(&text).expect("results are JSON");
        rows.as_array().expect("an array of rows").len()
    };
    for (file, phrase) in [
        ("envs.json", "small workspaces"),
        ("transcripts.json", "transcripts:"),
        ("heldout.json", "held-out transcripts:"),
        ("repos.json", "MIT-licensed projects"),
    ] {
        let rows = count(file);
        let number = match rows {
            5 => "Five".to_string(),
            n => n.to_string(),
        };
        let expected = format!("{number} {phrase}");
        assert!(
            readme.contains(&expected),
            "bench/results/{file} has {rows} rows; README.md does not say \"{expected}\""
        );
    }

    // The number of held-out scenarios is the number of distinct names.
    let text = read(&root.join("bench/results/heldout.json"));
    let rows: serde_json::Value = serde_json::from_str(&text).expect("results are JSON");
    let names: HashSet<&str> = rows
        .as_array()
        .expect("an array of rows")
        .iter()
        .filter_map(|row| row["scenario"].as_str())
        .collect();
    let expected = format!("{} further scenarios", names.len());
    assert!(
        readme.contains(&expected),
        "README.md does not say \"{expected}\""
    );
}

/// The report quotes the same files: every row of its tables is a row of
/// the committed results.
#[test]
fn the_report_quotes_rows_of_the_committed_results() {
    let root = root();
    let report = read(&root.join("docs/PAPER.md"));
    for (name, least) in [
        ("envs.md", 9),
        ("transcripts.md", 12),
        ("heldout.md", 11),
        ("scale.md", 6),
    ] {
        let results = read(&root.join("bench/results").join(name));
        let known: HashSet<&str> = results.lines().map(str::trim_end).collect();
        let quoted: Vec<&str> = block(&report, &format!("results:{name}"))
            .lines()
            .map(str::trim_end)
            .filter(|line| !line.is_empty())
            .collect();
        for line in &quoted {
            assert!(
                known.contains(line),
                "docs/PAPER.md quotes a line that is not in bench/results/{name}:\n{line}"
            );
        }
        assert!(
            quoted.len() >= least,
            "docs/PAPER.md quotes {} lines of {name}, expected at least {least}",
            quoted.len()
        );
    }
}
