//! The Markdown files as a reader on GitHub meets them: links and paths
//! that lead somewhere, tables with whole rows, code blocks that are closed.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::process::Command;

/// A line number and text.
type Line = (usize, String);

fn root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

/// The Markdown files of the repository, relative to its top: tracked ones
/// and new ones that are not ignored.
fn markdown_files() -> Vec<String> {
    let out = Command::new("git")
        .arg("-C")
        .arg(root())
        .args([
            "ls-files",
            "-z",
            "--cached",
            "--others",
            "--exclude-standard",
        ])
        .args(["--", "*.md"])
        .output()
        .expect("git ls-files");
    assert!(out.status.success(), "git ls-files failed");
    let mut files: Vec<String> = String::from_utf8(out.stdout)
        .expect("file names are UTF-8")
        .split('\0')
        .filter(|f| !f.is_empty() && root().join(f).is_file())
        .map(str::to_string)
        .collect();
    files.sort();
    files.dedup();
    assert!(files.iter().any(|f| f == "README.md"), "{files:?}");
    files
}

fn read(file: &str) -> String {
    let path = root().join(file);
    std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()))
}

/// The lines outside fenced code blocks, with their numbers. A fence that
/// is never closed is reported as a problem.
fn prose(file: &str, text: &str, problems: &mut Vec<String>) -> Vec<Line> {
    let mut out = Vec::new();
    let mut open: Option<usize> = None;
    for (i, line) in text.lines().enumerate() {
        if line.trim_start().starts_with("```") {
            open = match open {
                Some(_) => None,
                None => Some(i + 1),
            };
            continue;
        }
        if open.is_none() {
            out.push((i + 1, line.to_string()));
        }
    }
    if let Some(line) = open {
        problems.push(format!("{file}:{line}: this code block is never closed"));
    }
    out
}

/// Splits prose lines into the text outside `code spans` and the spans. A
/// span may run over a line break; a blank line ends it.
fn spans(lines: &[Line]) -> (Vec<Line>, Vec<Line>) {
    let mut outside = Vec::new();
    let mut inside = Vec::new();
    let mut in_span = false;
    for (number, line) in lines {
        if line.trim().is_empty() {
            in_span = false;
        }
        let mut text = String::new();
        for (i, part) in line.split('`').enumerate() {
            if i > 0 {
                in_span = !in_span;
            }
            if in_span {
                inside.push((*number, part.to_string()));
                text.push(' ');
            } else {
                text.push_str(part);
            }
        }
        outside.push((*number, text));
    }
    (outside, inside)
}

/// The targets of `[text](target)` and `![text](target)` in a line.
fn link_targets(line: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut rest = line;
    while let Some(at) = rest.find("](") {
        let after = &rest[at + 2..];
        let Some(end) = after.find(')') else { break };
        let target = after[..end].split_whitespace().next().unwrap_or("");
        out.push(target.trim_matches(|c| c == '<' || c == '>').to_string());
        rest = &after[end..];
    }
    out
}

/// The anchor GitHub gives a heading: lower case, punctuation dropped,
/// spaces turned into hyphens, a number appended to a repeated heading.
fn anchors(lines: &[Line]) -> HashSet<String> {
    let mut seen: HashMap<String, usize> = HashMap::new();
    let mut out = HashSet::new();
    for (_, line) in lines {
        let title = line.trim_start_matches('#');
        if title.len() == line.len() || !title.starts_with(' ') {
            continue;
        }
        let slug: String = title
            .trim()
            .to_lowercase()
            .chars()
            .filter(|c| c.is_alphanumeric() || matches!(c, ' ' | '-' | '_'))
            .map(|c| if c == ' ' { '-' } else { c })
            .collect();
        let count = seen.entry(slug.clone()).or_insert(0);
        out.insert(if *count == 0 {
            slug.clone()
        } else {
            format!("{slug}-{count}")
        });
        *count += 1;
    }
    out
}

/// The cells of a table row; `\|` is not a separator.
fn cells(row: &str) -> usize {
    row.trim().replace("\\|", "").matches('|').count() - 1
}

#[test]
fn links_and_anchors_lead_somewhere() {
    let mut problems = Vec::new();
    let mut checked = 0;
    for file in markdown_files() {
        let text = read(&file);
        let lines = prose(&file, &text, &mut problems);
        let (outside, _) = spans(&lines);
        let dir = Path::new(&file).parent().unwrap_or(Path::new(""));
        for (number, line) in &outside {
            for target in link_targets(line) {
                if target.contains("://") || target.starts_with("mailto:") {
                    continue;
                }
                checked += 1;
                let (path, anchor) = match target.split_once('#') {
                    Some((path, anchor)) => (path, Some(anchor)),
                    None => (target.as_str(), None),
                };
                let to = if path.is_empty() {
                    PathBuf::from(&file)
                } else {
                    dir.join(path)
                };
                if !root().join(&to).exists() {
                    problems.push(format!("{file}:{number}: {target} does not exist"));
                    continue;
                }
                let Some(anchor) = anchor else { continue };
                if to.extension().is_some_and(|e| e == "md") {
                    let to = to.to_string_lossy().to_string();
                    let other = read(&to);
                    let headings = anchors(&prose(&to, &other, &mut Vec::new()));
                    if !headings.contains(anchor) {
                        problems.push(format!(
                            "{file}:{number}: {to} has no heading for #{anchor}"
                        ));
                    }
                }
            }
        }
    }
    assert!(problems.is_empty(), "\n{}", problems.join("\n"));
    assert!(checked > 0, "no relative link was found to check");
}

#[test]
fn files_named_in_the_text_exist() {
    // Words that stand for a name the reader fills in.
    const PLACEHOLDERS: [&str; 6] = ["NAME", "FILE", "DIR", "PATCH", "SHA", "N"];
    const TOPS: [&str; 7] = [
        "src/",
        "tests/",
        "docs/",
        "scripts/",
        "examples/",
        "bench/results/",
        ".github/",
    ];
    let mut problems = Vec::new();
    let mut checked = 0;
    for file in markdown_files() {
        // The demo project is a fixture: its paths are its own.
        if file.starts_with("examples/demo/") {
            continue;
        }
        let text = read(&file);
        let lines = prose(&file, &text, &mut problems);
        let (_, inside) = spans(&lines);
        for (number, span) in inside {
            let name = span.trim();
            let plain = name
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '/' | '.' | '_' | '-'));
            let placeholder = name
                .split('/')
                .any(|part| PLACEHOLDERS.contains(&part.split('.').next().unwrap_or("")));
            if !plain || placeholder || !TOPS.iter().any(|top| name.starts_with(top)) {
                continue;
            }
            checked += 1;
            if !root().join(name).exists() {
                problems.push(format!("{file}:{number}: `{name}` does not exist"));
            }
        }
    }
    assert!(problems.is_empty(), "\n{}", problems.join("\n"));
    assert!(checked > 0, "no file name was found to check");
}

#[test]
fn tables_have_whole_rows() {
    let mut problems = Vec::new();
    let mut tables = 0;
    for file in markdown_files() {
        let text = read(&file);
        let lines = prose(&file, &text, &mut problems);
        let mut i = 0;
        while i < lines.len() {
            if !lines[i].1.trim_start().starts_with('|') {
                i += 1;
                continue;
            }
            let start = i;
            while i < lines.len() && lines[i].1.trim_start().starts_with('|') {
                i += 1;
            }
            let rows = &lines[start..i];
            tables += 1;
            let (first, header) = &rows[0];
            let width = cells(header);
            let ruled = rows.get(1).is_some_and(|(_, rule)| {
                rule.contains("---") && rule.chars().all(|c| matches!(c, '|' | '-' | ':' | ' '))
            });
            if !ruled {
                problems.push(format!(
                    "{file}:{first}: the table has no rule under its header"
                ));
            }
            for (number, row) in rows {
                if !row.trim_end().ends_with('|') {
                    problems.push(format!("{file}:{number}: the row does not end with |"));
                } else if cells(row) != width {
                    problems.push(format!(
                        "{file}:{number}: {} cells under a header of {width}",
                        cells(row)
                    ));
                }
            }
        }
    }
    assert!(problems.is_empty(), "\n{}", problems.join("\n"));
    assert!(tables > 0, "no table was found to check");
}

/// The README view on GitHub shows about 88 columns of a code block; the
/// rest of a longer line is cut off behind a scroll bar.
#[test]
fn code_blocks_of_the_readme_fit_the_page() {
    let mut problems = Vec::new();
    let mut inside = false;
    for (i, line) in read("README.md").lines().enumerate() {
        if line.trim_start().starts_with("```") {
            inside = !inside;
            continue;
        }
        let width = line.chars().count();
        if inside && width > 88 {
            problems.push(format!("README.md:{}: {width} columns", i + 1));
        }
    }
    assert!(problems.is_empty(), "\n{}", problems.join("\n"));
}

#[test]
fn the_checks_see_what_they_are_meant_to_see() {
    assert_eq!(
        link_targets("see [the method](docs/METHOD.md#6-limits) and ![a](b.svg \"t\")"),
        ["docs/METHOD.md#6-limits", "b.svg"]
    );
    let lines = vec![
        (1, "# Scale: `audit` on 1,000,010 objects".to_string()),
        (2, "## Limits".to_string()),
        (3, "## Limits".to_string()),
        (4, "#not a heading".to_string()),
    ];
    let found = anchors(&lines);
    assert!(
        found.contains("scale-audit-on-1000010-objects"),
        "{found:?}"
    );
    assert!(found.contains("limits") && found.contains("limits-1"));
    assert_eq!(found.len(), 3);
    assert_eq!(cells("| a | b \\| c | d |"), 3);

    let mut problems = Vec::new();
    let text = "text\n```sh\n[x](missing.md)\n```\n`src/a.rs` and\n`a\nb` [y](z.md)\n```\nopen";
    let lines = prose("t.md", text, &mut problems);
    assert_eq!(problems, ["t.md:8: this code block is never closed"]);
    let (outside, inside) = spans(&lines);
    let targets: Vec<String> = outside.iter().flat_map(|(_, l)| link_targets(l)).collect();
    assert_eq!(targets, ["z.md"]);
    let names: Vec<&str> = inside.iter().map(|(_, s)| s.as_str()).collect();
    assert_eq!(names, ["src/a.rs", "a", "b"]);
}
