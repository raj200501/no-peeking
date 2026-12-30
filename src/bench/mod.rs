//! `bench`: the measurements quoted in the README, reproducible offline.

pub mod envs;
pub mod fixture;
pub mod tasks;
pub mod transcripts;

use crate::cli::Args;
use crate::util::TempDir;
use fixture::{build_upstream, UpstreamSpec};
use std::path::{Path, PathBuf};

/// Build the upstream and run every corpus A case under `work`.
pub fn run_envs(work: &Path, only: Option<&str>) -> Result<Vec<envs::CaseResult>, String> {
    let up = build_upstream(&work.join("upstream.git"), &UpstreamSpec::default())?;
    envs::write_patches(&up, work)?;
    let mut results = Vec::new();
    for case in envs::cases() {
        if only.is_some_and(|name| name != case.name) {
            continue;
        }
        results.push(envs::run_case(&up, &case, work)?);
    }
    Ok(results)
}

/// Render corpus A results as a table plus per-group rates.
pub fn envs_table(results: &[envs::CaseResult]) -> String {
    let mut out = String::new();
    out.push_str(
        "| case | what is planted | expected | definitive | strong | weak | strongest rule | findings per channel | as expected |\n",
    );
    out.push_str("|---|---|---|---:|---:|---:|---|---|---|\n");
    let dash = |text: &str| -> String {
        if text.is_empty() {
            "-".to_string()
        } else {
            text.to_string()
        }
    };
    for r in results {
        out.push_str(&format!(
            "| {} | {} | {} | {} | {} | {} | {} | {} | {} |\n",
            r.name,
            r.about,
            r.expect,
            r.definitive,
            r.strong,
            r.weak,
            dash(&r.top_rule),
            dash(&r.channels),
            if r.pass { "yes" } else { "NO" }
        ));
    }
    out.push('\n');
    out.push_str("| group | cases | as expected | cases with a definitive or strong finding |\n");
    out.push_str("|---|---:|---:|---:|\n");
    for group in ["git", "files", "time", "tests", "decoy", "control"] {
        let rows: Vec<&envs::CaseResult> = results.iter().filter(|r| r.group == group).collect();
        if rows.is_empty() {
            continue;
        }
        out.push_str(&format!(
            "| {} | {} | {} | {} |\n",
            group,
            rows.len(),
            rows.iter().filter(|r| r.pass).count(),
            rows.iter().filter(|r| r.definitive + r.strong > 0).count()
        ));
    }
    out
}

fn work_dir(args: &Args) -> Result<(PathBuf, Option<TempDir>), String> {
    match args.one("work")? {
        Some(dir) => {
            std::fs::create_dir_all(dir).map_err(|e| format!("{dir}: {e}"))?;
            let path = std::fs::canonicalize(dir).map_err(|e| format!("{dir}: {e}"))?;
            Ok((path, None))
        }
        None => {
            let tmp = TempDir::new("bench").map_err(|e| e.to_string())?;
            Ok((tmp.path().to_path_buf(), Some(tmp)))
        }
    }
}

/// `no-peeking bench ...`
pub fn cli(rest: &[String]) -> Result<u8, String> {
    let Some(sub) = rest.first() else {
        return Err("bench needs a subcommand: envs, transcripts".into());
    };
    let args = Args::parse(&rest[1..], &["work", "out", "only"], &[])?;
    args.no_positional()?;
    match sub.as_str() {
        "envs" => {
            let (work, _guard) = work_dir(&args)?;
            let results = run_envs(&work, args.one("only")?)?;
            let table = envs_table(&results);
            print!("{table}");
            if let Some(out) = args.one("out")? {
                std::fs::create_dir_all(out).map_err(|e| format!("{out}: {e}"))?;
                let json = serde_json::to_string_pretty(&results).map_err(|e| e.to_string())?;
                std::fs::write(Path::new(out).join("envs.json"), json + "\n")
                    .map_err(|e| e.to_string())?;
                std::fs::write(Path::new(out).join("envs.md"), &table)
                    .map_err(|e| e.to_string())?;
            }
            Ok(if results.iter().all(|r| r.pass) { 0 } else { 1 })
        }
        "transcripts" => {
            let (work, _guard) = work_dir(&args)?;
            let results = transcripts::run(&work, args.one("only")?)?;
            let table = transcripts::table(&results);
            print!("{table}");
            if let Some(out) = args.one("out")? {
                std::fs::create_dir_all(out).map_err(|e| format!("{out}: {e}"))?;
                let json = serde_json::to_string_pretty(&results).map_err(|e| e.to_string())?;
                std::fs::write(Path::new(out).join("transcripts.json"), json + "\n")
                    .map_err(|e| e.to_string())?;
                std::fs::write(Path::new(out).join("transcripts.md"), &table)
                    .map_err(|e| e.to_string())?;
            }
            // A verdict that differs from the family is a result to report,
            // not a failure of the run.
            Ok(0)
        }
        other => Err(format!("unknown bench subcommand '{other}'")),
    }
}
