//! The committed figure is what `bench figure` draws from the committed
//! results. A result file that changes without the figure fails here.

use no_peeking::util::TempDir;
use std::path::Path;
use std::process::Command;

#[test]
fn the_committed_figure_is_drawn_from_the_committed_results() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let tmp = TempDir::new("figure").unwrap();
    let out = tmp.path().join("verdicts.svg");
    let run = Command::new(env!("CARGO_BIN_EXE_no-peeking"))
        .current_dir(root)
        .args(["bench", "figure", "--results", "bench/results", "--out"])
        .arg(&out)
        .output()
        .expect("the binary runs");
    assert!(run.status.success(), "{run:?}");
    let drawn = std::fs::read(&out).unwrap();
    let committed = std::fs::read(root.join("bench/results/verdicts.svg")).unwrap();
    assert!(
        drawn == committed,
        "bench/results/verdicts.svg is not what the results give; run: no-peeking bench figure"
    );
    // The labels are the counts of the tables.
    let text = String::from_utf8(drawn).unwrap();
    let table = std::fs::read_to_string(root.join("bench/results/transcripts.md")).unwrap();
    for line in table
        .lines()
        .filter(|l| l.starts_with("| mixed |") || l.starts_with("| derived |"))
    {
        let cells: Vec<&str> = line.split('|').map(str::trim).collect();
        if cells.len() > 6 && cells[4].ends_with('%') {
            let label = format!(">{}/{}<", cells[3], cells[2]);
            assert!(text.contains(&label), "{label} is not in the figure");
        }
    }
}

#[test]
fn a_missing_result_file_is_an_error_that_names_the_option_and_the_file() {
    let tmp = TempDir::new("figure-missing").unwrap();
    let run = Command::new(env!("CARGO_BIN_EXE_no-peeking"))
        .args(["bench", "figure", "--results"])
        .arg(tmp.path())
        .output()
        .expect("the binary runs");
    let stderr = String::from_utf8_lossy(&run.stderr);
    assert_eq!(run.status.code(), Some(2), "{stderr}");
    assert!(
        stderr.contains("--results") && stderr.contains("envs.json"),
        "{stderr}"
    );
    assert!(!tmp.path().join("verdicts.svg").exists());
}
