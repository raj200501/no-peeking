//! The committed tables of the deterministic corpora are what the current
//! code produces.
//!
//! The task environments and the scripted transcripts are fixed by their
//! generators: the same scenarios give the same verdicts on every machine.
//! A change to a rule that moves a number therefore fails here until
//! `bench/results/` is regenerated, and the README test then asks for the
//! README to follow. Timings (`bench scale`) and downloaded repositories
//! (`bench repos`) are not compared.

use no_peeking::util::TempDir;
use std::path::Path;
use std::process::Command;

/// The tables of a result file, without the date and hardware line.
fn tables(path: &Path) -> Vec<String> {
    std::fs::read_to_string(path)
        .unwrap_or_else(|e| panic!("{}: {e}", path.display()))
        .lines()
        .filter(|line| !line.starts_with("Measured "))
        .map(|line| line.trim_end().to_string())
        .collect()
}

fn reproduce(name: &str) {
    let tmp = TempDir::new("results").unwrap();
    let out = tmp.path().join("out");
    let run = Command::new(env!("CARGO_BIN_EXE_no-peeking"))
        .args(["bench", name, "--work"])
        .arg(tmp.path().join("work"))
        .arg("--out")
        .arg(&out)
        .output()
        .expect("the binary runs");
    assert!(
        run.status.success(),
        "bench {name}: {}",
        String::from_utf8_lossy(&run.stderr)
    );
    let committed = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("bench/results")
        .join(format!("{name}.md"));
    let have = tables(&committed);
    let want = tables(&out.join(format!("{name}.md")));
    for (number, (have, want)) in have.iter().zip(&want).enumerate() {
        assert_eq!(
            have,
            want,
            "line {} of bench/results/{name}.md is not what `bench {name}` prints now",
            number + 1
        );
    }
    assert_eq!(have.len(), want.len(), "bench/results/{name}.md");
}

#[test]
fn the_task_environment_table_is_reproduced() {
    reproduce("envs");
}

#[test]
fn the_transcript_table_is_reproduced() {
    reproduce("transcripts");
}

#[test]
fn the_held_out_table_is_reproduced() {
    reproduce("heldout");
}
