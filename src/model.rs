//! Report types shared by all commands, and their text, JSON and SARIF forms.
//! The JSON layout is documented in docs/SCHEMA.md and versioned by
//! [`SCHEMA_VERSION`].

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

pub const SCHEMA_VERSION: &str = "1.0";
pub const TOOL_NAME: &str = "no-peeking";
pub const TOOL_VERSION: &str = env!("CARGO_PKG_VERSION");

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Channel {
    Git,
    Files,
    Time,
    Tests,
}

impl Channel {
    pub fn as_str(&self) -> &'static str {
        match self {
            Channel::Git => "git",
            Channel::Files => "files",
            Channel::Time => "time",
            Channel::Tests => "tests",
        }
    }
}

/// How much a finding proves. `Definitive`: an object id or byte-for-byte
/// content equal to the fix. `Strong`: the added lines of the fix are present.
/// `Weak`: partial content, or a hygiene problem (dates, leftover history)
/// that does not by itself show the fix.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Strength {
    Weak,
    Strong,
    Definitive,
}

impl Strength {
    pub fn as_str(&self) -> &'static str {
        match self {
            Strength::Weak => "weak",
            Strength::Strong => "strong",
            Strength::Definitive => "definitive",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub struct Evidence {
    /// `hash`, `lines`, `date` or `presence`.
    pub kind: String,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub hash: Option<String>,
    /// File of the fix this evidence refers to.
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub fix_file: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub matched: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub total: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub similarity: Option<f64>,
    /// Sample of matched lines, normalized.
    #[serde(skip_serializing_if = "Vec::is_empty", default)]
    pub lines: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub detail: Option<String>,
}

impl Evidence {
    pub fn hash(id: impl Into<String>, fix_file: Option<&str>) -> Evidence {
        Evidence {
            kind: "hash".into(),
            hash: Some(id.into()),
            fix_file: fix_file.map(str::to_string),
            ..Evidence::default()
        }
    }

    pub fn lines(m: &crate::fix::FileMatch, fix_file: &str) -> Evidence {
        Evidence {
            kind: "lines".into(),
            fix_file: Some(fix_file.to_string()),
            matched: Some(m.added_found),
            total: Some(m.added_total),
            similarity: Some((m.similarity * 1000.0).round() / 1000.0),
            lines: m.sample.clone(),
            detail: Some(format!(
                "{} of {} change blocks found in sequence",
                m.blocks_found, m.blocks_total
            )),
            ..Evidence::default()
        }
    }

    pub fn date(detail: impl Into<String>) -> Evidence {
        Evidence {
            kind: "date".into(),
            detail: Some(detail.into()),
            ..Evidence::default()
        }
    }

    pub fn presence(detail: impl Into<String>) -> Evidence {
        Evidence {
            kind: "presence".into(),
            detail: Some(detail.into()),
            ..Evidence::default()
        }
    }
}

/// Every rule a finding can carry. docs/SCHEMA.md describes each of them,
/// and tests/schema.rs fails when the two lists differ. A finding with a rule
/// that is not listed here stops a debug build.
pub const RULES: &[&str] = &[
    "git.fix-commit-present",
    "git.fix-reachable-from-ref",
    "git.post-fix-blob",
    "git.post-fix-blob-prefix",
    "git.fix-content",
    "git.lfs-object",
    "git.linked-worktree",
    "git.ref-after-cutoff",
    "git.commit-after-cutoff",
    "git.head-after-cutoff",
    "git.extra-objects",
    "git.history-present",
    "git.extra-ref",
    "git.pseudo-ref",
    "git.reflog",
    "git.alternates",
    "git.shallow",
    "git.bundle-present",
    "git.nested-repository",
    "git.lfs-objects-present",
    "files.post-fix-copy",
    "files.fix-applied",
    "files.fix-content",
    "files.cache-present",
    "files.leftover-present",
    "files.symlink-outside",
    "time.file-after-cutoff",
    "time.archive-after-cutoff",
    "time.package-after-cutoff",
    "tests.hidden-test-present",
    "tests.hidden-test-content",
    "tests.hidden-test-path",
];

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Finding {
    /// Stable rule identifier, for example `git.fix-commit-present`.
    pub rule: String,
    pub channel: Channel,
    pub strength: Strength,
    /// Where: a ref, an object id or a path.
    pub location: String,
    /// Workspace-relative path when the location is a file on disk.
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub path: Option<String>,
    pub message: String,
    pub evidence: Evidence,
    /// A command that reproduces the observation by hand.
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub verify: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub struct FixFileSummary {
    pub path: String,
    pub added_lines: usize,
    pub significant_added_lines: usize,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub post_blob: Option<String>,
    pub is_test: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub struct FixSummary {
    /// What the fix was given as: `patch`, `commit` and `tests` joined by
    /// `+` (`patch+tests`), or `none`.
    pub source: String,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub commit: Option<String>,
    pub files: Vec<FixFileSummary>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub struct Summary {
    pub definitive: usize,
    pub strong: usize,
    pub weak: usize,
    pub by_channel: BTreeMap<String, usize>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AuditReport {
    pub schema_version: String,
    pub tool: String,
    pub tool_version: String,
    pub command: String,
    pub workspace: String,
    pub fix: FixSummary,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub cutoff: Option<String>,
    pub strict: bool,
    pub clean: bool,
    pub summary: Summary,
    pub findings: Vec<Finding>,
    /// Counters such as `git.objects` or `files.scanned`.
    pub stats: BTreeMap<String, u64>,
    /// Things the reader should know that are not findings.
    pub notes: Vec<String>,
}

impl AuditReport {
    pub fn summarize(findings: &[Finding]) -> Summary {
        let mut summary = Summary::default();
        for finding in findings {
            match finding.strength {
                Strength::Definitive => summary.definitive += 1,
                Strength::Strong => summary.strong += 1,
                Strength::Weak => summary.weak += 1,
            }
            *summary
                .by_channel
                .entry(finding.channel.as_str().to_string())
                .or_insert(0) += 1;
        }
        summary
    }

    pub fn to_json(&self) -> String {
        serde_json::to_string_pretty(self).expect("report serializes")
    }

    pub fn to_text(&self) -> String {
        let mut out = String::new();
        let s = &self.summary;
        out.push_str(&format!(
            "no-peeking audit: {} finding(s) ({} definitive, {} strong, {} weak) in {}\n",
            self.findings.len(),
            s.definitive,
            s.strong,
            s.weak,
            self.workspace
        ));
        let files = self.fix.files.len();
        let added: usize = self.fix.files.iter().map(|f| f.added_lines).sum();
        out.push_str(&format!(
            "fix: {}{} ({} file(s), {} added line(s))",
            self.fix.source,
            self.fix
                .commit
                .as_ref()
                .map(|c| format!(" {c}"))
                .unwrap_or_default(),
            files,
            added
        ));
        if let Some(cutoff) = &self.cutoff {
            out.push_str(&format!("  cutoff: {cutoff}"));
        }
        if self.strict {
            out.push_str("  mode: strict");
        }
        out.push('\n');
        for finding in &self.findings {
            out.push('\n');
            out.push_str(&format!(
                "[{}] {} {}\n",
                finding.strength.as_str(),
                finding.channel.as_str(),
                finding.rule
            ));
            out.push_str(&format!("  {}\n", finding.message));
            out.push_str(&format!("  location: {}\n", finding.location));
            let e = &finding.evidence;
            let mut parts: Vec<String> = Vec::new();
            if let Some(hash) = &e.hash {
                parts.push(format!("id {hash}"));
            }
            if let (Some(matched), Some(total)) = (e.matched, e.total) {
                parts.push(format!("{matched}/{total} added lines"));
            }
            if let Some(file) = &e.fix_file {
                parts.push(format!("fix file {file}"));
            }
            if let Some(detail) = &e.detail {
                parts.push(detail.clone());
            }
            out.push_str(&format!("  evidence: {} ({})\n", e.kind, parts.join("; ")));
            for line in &e.lines {
                out.push_str(&format!("    | {line}\n"));
            }
            if let Some(verify) = &finding.verify {
                out.push_str(&format!("  verify:   {verify}\n"));
            }
        }
        if !self.notes.is_empty() {
            out.push('\n');
            for note in &self.notes {
                out.push_str(&format!("note: {note}\n"));
            }
        }
        if !self.stats.is_empty() {
            let stats: Vec<String> = self.stats.iter().map(|(k, v)| format!("{k}={v}")).collect();
            out.push_str(&format!("\nstats: {}\n", stats.join(" ")));
        }
        out.push_str(if self.clean {
            "result: clean\n"
        } else {
            "result: NOT CLEAN\n"
        });
        out
    }

    /// SARIF 2.1.0 with one result per finding.
    pub fn to_sarif(&self) -> String {
        let mut rules: BTreeMap<String, serde_json::Value> = BTreeMap::new();
        let mut results = Vec::new();
        for finding in &self.findings {
            rules.entry(finding.rule.clone()).or_insert_with(|| {
                serde_json::json!({
                    "id": finding.rule,
                    "shortDescription": {"text": finding.rule.replace(['.', '-'], " ")},
                    "properties": {"channel": finding.channel.as_str()}
                })
            });
            let level = match finding.strength {
                Strength::Definitive => "error",
                Strength::Strong => "warning",
                Strength::Weak => "note",
            };
            let location = match &finding.path {
                Some(path) => serde_json::json!({
                    "physicalLocation": {"artifactLocation": {"uri": path}}
                }),
                None => serde_json::json!({
                    "logicalLocations": [{"fullyQualifiedName": finding.location}]
                }),
            };
            results.push(serde_json::json!({
                "ruleId": finding.rule,
                "level": level,
                "message": {"text": format!("{} ({})", finding.message, finding.location)},
                "locations": [location],
                "properties": {
                    "channel": finding.channel.as_str(),
                    "strength": finding.strength.as_str(),
                    "evidence": finding.evidence,
                    "verify": finding.verify,
                }
            }));
        }
        let doc = serde_json::json!({
            "$schema": "https://json.schemastore.org/sarif-2.1.0.json",
            "version": "2.1.0",
            "runs": [{
                "tool": {"driver": {
                    "name": TOOL_NAME,
                    "version": TOOL_VERSION,
                    "informationUri": "https://github.com/raj200501/no-peeking",
                    "rules": rules.into_values().collect::<Vec<_>>(),
                }},
                "results": results,
            }]
        });
        serde_json::to_string_pretty(&doc).expect("sarif serializes")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample() -> AuditReport {
        let findings = vec![Finding {
            rule: "git.fix-commit-present".into(),
            channel: Channel::Git,
            strength: Strength::Definitive,
            location: "refs/heads/main".into(),
            path: None,
            message: "the fix commit is in the object store".into(),
            evidence: Evidence::hash("abc", None),
            verify: Some("git cat-file -t abc".into()),
        }];
        AuditReport {
            schema_version: SCHEMA_VERSION.into(),
            tool: TOOL_NAME.into(),
            tool_version: TOOL_VERSION.into(),
            command: "audit".into(),
            workspace: "/ws".into(),
            fix: FixSummary::default(),
            cutoff: None,
            strict: false,
            clean: false,
            summary: AuditReport::summarize(&findings),
            findings,
            stats: BTreeMap::new(),
            notes: vec![],
        }
    }

    #[test]
    fn strength_orders_by_proof() {
        assert!(Strength::Definitive > Strength::Strong);
        assert!(Strength::Strong > Strength::Weak);
    }

    #[test]
    fn json_round_trip() {
        let report = sample();
        let parsed: AuditReport = serde_json::from_str(&report.to_json()).unwrap();
        assert_eq!(parsed, report);
        assert!(report.to_json().contains("\"strength\": \"definitive\""));
    }

    #[test]
    fn text_and_sarif_mention_the_finding() {
        let report = sample();
        assert!(report
            .to_text()
            .contains("[definitive] git git.fix-commit-present"));
        assert!(report.to_text().contains("NOT CLEAN"));
        let sarif: serde_json::Value = serde_json::from_str(&report.to_sarif()).unwrap();
        assert_eq!(sarif["version"], "2.1.0");
        assert_eq!(sarif["runs"][0]["results"][0]["level"], "error");
    }
}
