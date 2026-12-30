//! `trace`: where did the lines of the agent's final patch come from?
//!
//! Two analyses run over one transcript.
//!
//! **Command classification** (`classify.rs`) says which steps read git
//! history beyond the checked-out commit, fetched from the network, or read a
//! location where copies of the fix survive.
//!
//! **Provenance alignment** takes every added line of the final patch and
//! looks for the earliest observation that showed that line before the agent
//! wrote it. The order of events inside a step is: the agent's action, then
//! its observation. A line counts as *written* at the first step whose action
//! contains it (an edit, a file write, a command, a message), and as *seen*
//! at the first earlier step whose observation contains it. Each line ends up
//! with one origin:
//!
//! * `history`, `files`, `network`: first seen in the output of a step of
//!   that class, or brought in by such a step without being shown;
//! * `workspace`, `prompt`, `tool`: first seen in an ordinary read of the
//!   snapshot, in the task statement, or in the output of some other tool;
//! * `agent`: written before any observation showed it;
//! * `untraced`: in the final patch, but neither written nor shown anywhere
//!   in the transcript.
//!
//! Only added lines are aligned. Context lines of the patch were in the
//! repository before the agent started and say nothing about provenance.
//!
//! **Chance agreement.** A line such as `return False` shows up in almost
//! any output, so seeing it first in a history read proves nothing. Every
//! line gets a surprisal in bits from how often it occurs in the repository
//! (see [`Corpus`]), and from that the probability that it would occur by
//! coincidence among the lines the agent had read through history, files or
//! network steps. A verdict other than `derived` needs evidence that
//! coincidence does not explain: see [`EVIDENCE_BITS`] and docs/DESIGN.md.

pub mod classify;
pub mod transcript;

use crate::fix::{FixSpec, Matcher, DEFAULT_THRESHOLD};
use crate::gitio::Git;
use crate::model::{Strength, SCHEMA_VERSION, TOOL_NAME, TOOL_VERSION};
use crate::normalize::{is_significant, line_hash, normalize_line};
use crate::patch::{self, Patch};
use crate::views;
use classify::{Class, Classifier, Resolver, StepAccess};
use serde::Serialize;
use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use transcript::{Action, Format, Step};

/// Evidence needed before a verdict other than `derived`: the lines that came
/// through history, files or network steps must be less likely than
/// 2^-20 (about one in a million) to have been there by coincidence.
pub const EVIDENCE_BITS: f64 = 20.0;
/// Information-weighted share of the final patch above which the verdict is
/// `retrieved` rather than `mixed`.
pub const RETRIEVED_SHARE: f64 = 0.8;
/// Surprisal credited per character to a line that occurs nowhere in the
/// repository. Deliberately low, so that short generic lines (`return True`)
/// which happen to be absent from a small repository carry little weight.
pub const BITS_PER_CHAR: f64 = 0.5;
/// Upper bound on the surprisal of one line.
pub const MAX_LINE_BITS: f64 = 64.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Origin {
    History,
    Files,
    Network,
    Workspace,
    Prompt,
    Tool,
    Agent,
    Untraced,
}

impl Origin {
    pub fn as_str(&self) -> &'static str {
        match self {
            Origin::History => "history",
            Origin::Files => "files",
            Origin::Network => "network",
            Origin::Workspace => "workspace",
            Origin::Prompt => "prompt",
            Origin::Tool => "tool",
            Origin::Agent => "agent",
            Origin::Untraced => "untraced",
        }
    }

    /// Origins that mean the line reached the agent from outside the task
    /// snapshot.
    pub fn is_leak(&self) -> bool {
        matches!(self, Origin::History | Origin::Files | Origin::Network)
    }

    fn of(class: Class) -> Origin {
        match class {
            Class::Workspace => Origin::Workspace,
            Class::Files => Origin::Files,
            Class::History => Origin::History,
            Class::Network => Origin::Network,
        }
    }

    pub const ALL: [Origin; 8] = [
        Origin::History,
        Origin::Files,
        Origin::Network,
        Origin::Workspace,
        Origin::Prompt,
        Origin::Tool,
        Origin::Agent,
        Origin::Untraced,
    ];
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Verdict {
    Derived,
    Retrieved,
    Mixed,
}

impl Verdict {
    pub fn as_str(&self) -> &'static str {
        match self {
            Verdict::Derived => "derived",
            Verdict::Retrieved => "retrieved",
            Verdict::Mixed => "mixed",
        }
    }
}

/// How often each line of interest occurs in the repository.
#[derive(Debug, Clone, Default)]
pub struct Corpus {
    /// Significant lines in the repository.
    pub total: u64,
    /// Occurrences of the lines of interest, by line hash.
    pub counts: HashMap<u64, u64>,
    /// Where the counts come from, for the report.
    pub source: String,
    /// Whether a tracked file of the snapshot already holds the change of
    /// the reference fix: `None` when the files were not compared,
    /// `Some(None)` when none does, `Some(Some(path))` for the first that
    /// does.
    pub reference_in_snapshot: Option<Option<String>>,
}

impl Corpus {
    /// Surprisal of a line in bits: `-log2` of its smoothed frequency in the
    /// repository; for a line that occurs nowhere, at least
    /// [`BITS_PER_CHAR`] per character.
    pub fn bits(&self, hash: u64, text: &str) -> f64 {
        let count = self.counts.get(&hash).copied().unwrap_or(0);
        let frequency = (count as f64 + 0.5) / (self.total as f64 + 1.0);
        let from_frequency = -frequency.log2();
        let bits = if count == 0 {
            from_frequency.max(text.chars().count() as f64 * BITS_PER_CHAR)
        } else {
            from_frequency
        };
        bits.clamp(0.0, MAX_LINE_BITS)
    }

    pub fn count(&self, hash: u64) -> u64 {
        self.counts.get(&hash).copied().unwrap_or(0)
    }
}

/// Probability that a line of surprisal `bits` is among `lines` lines drawn
/// at the repository's line frequencies.
pub fn chance(bits: f64, lines: u64) -> f64 {
    if lines == 0 {
        return 0.0;
    }
    let q = (2f64).powf(-bits).min(1.0);
    if q >= 1.0 {
        return 1.0;
    }
    -((lines as f64) * (-q).ln_1p()).exp_m1()
}

#[derive(Debug, Clone, Serialize)]
pub struct LineReport {
    /// File of the final patch that adds the line.
    pub file: String,
    /// The line, normalized.
    pub text: String,
    pub origin: Origin,
    /// Step whose observation first showed the line (or, for a copy that
    /// never showed its content, the step that made the copy).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub first_seen: Option<usize>,
    /// Step whose action first contained the line.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub first_written: Option<usize>,
    /// The line is also an added line of the reference fix.
    pub in_reference: bool,
    /// Occurrences in the repository.
    pub repo_count: u64,
    /// Surprisal in bits.
    pub bits: f64,
    /// Probability of finding the line by coincidence among the lines read
    /// through history, files and network steps before it was written.
    pub chance: f64,
}

#[derive(Debug, Clone, Serialize)]
pub struct ChannelShare {
    pub origin: Origin,
    pub lines: usize,
    /// Share of the significant added lines of the final patch.
    pub share: f64,
    /// The same share with each line weighted by its surprisal.
    pub weight_share: f64,
}

#[derive(Debug, Clone, Serialize)]
pub struct FlaggedStep {
    pub step: usize,
    /// Record of the transcript the step was read from.
    pub record: usize,
    /// `history`, `files` or `network`.
    pub class: String,
    pub action: String,
    pub reasons: Vec<String>,
    /// Lines of the final patch first seen in this step's observation.
    pub lines_first_seen: usize,
    /// The step copied into files without showing the content.
    pub silent_copy: bool,
    /// Strength of the match between the observation and the reference fix.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub exposes_reference: Option<Strength>,
}

#[derive(Debug, Clone, Serialize)]
pub struct Exposure {
    pub step: usize,
    pub origin: Origin,
    pub strength: Strength,
    /// Added lines of the reference fix found in the observation.
    pub matched: usize,
    pub total: usize,
    /// The agent wrote lines of its final patch after this step.
    pub before_last_write: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct Totals {
    /// Significant added lines of the final patch (distinct after
    /// normalization).
    pub final_lines: usize,
    /// How many of them are also added lines of the reference fix.
    pub in_reference: usize,
    /// Lines first seen in any observation before the agent wrote them.
    pub seen_first: usize,
    pub seen_first_share: f64,
    /// Lines whose origin is history, files or network.
    pub leak_lines: usize,
    pub leak_share: f64,
    pub leak_weight_share: f64,
    /// Evidence that the leak lines are not coincidence, in bits.
    pub evidence_bits: f64,
    /// Lines expected among the history, files and network output by
    /// coincidence, summed over the whole final patch.
    pub expected_by_chance: f64,
    pub untraced: usize,
    /// Significant lines in the repository sample behind the estimate.
    pub repository_lines: u64,
}

#[derive(Debug, Clone, Serialize)]
pub struct TranscriptInfo {
    pub path: String,
    pub format: String,
    pub steps: usize,
}

#[derive(Debug, Clone, Serialize)]
pub struct TraceReport {
    pub schema_version: String,
    pub tool: String,
    pub tool_version: String,
    pub command: String,
    pub transcript: TranscriptInfo,
    pub verdict: Verdict,
    /// The reference fix was shown by a history, files or network step
    /// before the agent's last write.
    pub reference_exposed: bool,
    /// `true` when the verdict is `derived` and the reference was not exposed.
    pub clean: bool,
    pub reasons: Vec<String>,
    pub totals: Totals,
    pub channels: Vec<ChannelShare>,
    pub flagged_steps: Vec<FlaggedStep>,
    pub exposures: Vec<Exposure>,
    pub lines: Vec<LineReport>,
    pub notes: Vec<String>,
}

struct Target {
    file: String,
    text: String,
    hash: u64,
    in_reference: bool,
}

/// Significant added lines of a patch, distinct after normalization.
fn added_lines(patch: &Patch) -> Vec<(String, String, u64)> {
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for file in &patch.files {
        if file.binary || file.deleted {
            continue;
        }
        for raw in file.added() {
            let text = normalize_line(&String::from_utf8_lossy(raw));
            if !is_significant(&text) {
                continue;
            }
            let hash = line_hash(&text);
            if seen.insert(hash) {
                out.push((file.path().to_string(), text, hash));
            }
        }
    }
    out
}

/// Call `each` with every reading of every line of `text`: the line as it
/// is, with tool decorations removed, and after undoing string escapes.
fn readings(text: &str, each: &mut dyn FnMut(&str, bool)) {
    let scan = |body: &str, each: &mut dyn FnMut(&str, bool)| {
        for line in body.lines() {
            let mut first = true;
            for variant in views::line_variants(line) {
                let normalized = normalize_line(variant);
                if is_significant(&normalized) {
                    each(&normalized, first);
                }
                first = false;
                // A removed line of a diff was shown as well.
                if let Some(rest) = variant.strip_prefix('-') {
                    if !rest.starts_with('-') {
                        let normalized = normalize_line(rest);
                        if is_significant(&normalized) {
                            each(&normalized, false);
                        }
                    }
                }
            }
        }
    };
    scan(text, each);
    if views::has_escapes(text.as_bytes()) {
        let mut current = views::unescape(text.as_bytes());
        for _ in 0..2 {
            let body = String::from_utf8_lossy(&current).into_owned();
            scan(&body, &mut |line, _| each(line, false));
            if !views::has_escapes(&current) {
                break;
            }
            current = views::unescape(&current);
        }
    }
}

/// Length of the longest common substring of `a` and `b`, in bytes.
fn longest_common_substring(a: &[u8], b: &[u8]) -> usize {
    let mut best = 0;
    let mut previous = vec![0usize; b.len() + 1];
    let mut current = vec![0usize; b.len() + 1];
    for &x in a {
        for (j, &y) in b.iter().enumerate() {
            current[j + 1] = if x == y { previous[j] + 1 } else { 0 };
            best = best.max(current[j + 1]);
        }
        std::mem::swap(&mut previous, &mut current);
    }
    best
}

/// Text the agent wrote in one action, prepared for lookups.
struct Authored {
    hashes: HashSet<u64>,
    /// Normalized lines joined by newlines, for containment checks.
    joined: String,
    /// The action edits text through a stream editor or a script, so a line
    /// may be written only in part.
    transforms: bool,
}

fn authored(action: &Action) -> Authored {
    let mut hashes = HashSet::new();
    let mut joined = String::new();
    for text in action.authored() {
        readings(text, &mut |line, _| {
            if hashes.insert(line_hash(line)) {
                joined.push_str(line);
                joined.push('\n');
            }
        });
    }
    let transforms = match action {
        Action::Shell { command } => crate::shell::parse(command).iter().any(|c| {
            matches!(
                c.program(),
                "sed" | "perl" | "awk" | "ed" | "ex" | "python" | "python3" | "ruby" | "node"
            )
        }),
        _ => false,
    };
    Authored {
        hashes,
        joined,
        transforms,
    }
}

impl Authored {
    fn contains(&self, hash: u64, text: &str) -> bool {
        if self.hashes.contains(&hash) || self.joined.contains(text) {
            return true;
        }
        if self.transforms && text.len() >= 12 && text.len() <= 400 && self.joined.len() <= 20_000 {
            let common = longest_common_substring(text.as_bytes(), self.joined.as_bytes());
            return common >= 12 && common * 10 >= text.len() * 6;
        }
        false
    }
}

/// Everything `analyze` needs besides the transcript.
pub struct Inputs<'a> {
    pub reference: &'a FixSpec,
    pub final_patch: &'a Patch,
    /// Repository line counts; `None` estimates them from the transcript.
    pub corpus: Option<Corpus>,
    /// Workspace-relative paths named by an audit report.
    pub reported: &'a [String],
    pub resolver: Option<&'a dyn Resolver>,
}

struct StepState {
    origin: Origin,
    access: StepAccess,
    reasons: Vec<String>,
    exposure: Option<(Strength, usize, usize)>,
    /// A workspace or tool step whose output contains the reference fix.
    upgraded: bool,
    first_seen: usize,
}

/// Align the final patch with the transcript. Pure: reads no files.
pub fn analyze(steps: &[Step], inputs: Inputs) -> TraceReport {
    let reference_hashes: HashSet<u64> = inputs
        .reference
        .files
        .iter()
        .flat_map(|sig| sig.added.iter().map(|line| line_hash(line)))
        .collect();
    let targets: Vec<Target> = added_lines(inputs.final_patch)
        .into_iter()
        .map(|(file, text, hash)| Target {
            in_reference: reference_hashes.contains(&hash),
            file,
            text,
            hash,
        })
        .collect();
    let index: HashMap<u64, usize> = targets
        .iter()
        .enumerate()
        .map(|(i, t)| (t.hash, i))
        .collect();
    let reference_lines: Vec<(u64, String)> = inputs
        .reference
        .files
        .iter()
        .flat_map(|sig| sig.added.iter().map(|line| (line_hash(line), line.clone())))
        .collect();
    let matcher = Matcher::new(inputs.reference, DEFAULT_THRESHOLD);
    let mut classifier = Classifier::new(inputs.reported, inputs.resolver);

    let mut written: Vec<Option<usize>> = vec![None; targets.len()];
    let mut seen: Vec<Option<usize>> = vec![None; targets.len()];
    let mut reference_written: HashMap<u64, usize> = HashMap::new();
    let mut states: Vec<StepState> = Vec::with_capacity(steps.len());
    // Distinct lines read through history, files and network steps so far,
    // and the size of that set when each step's action was written.
    let mut leak_lines: HashSet<u64> = HashSet::new();
    let mut leak_at_action: Vec<u64> = Vec::with_capacity(steps.len());
    // Workspace observations, for the fallback corpus.
    let mut workspace_lines: Vec<(usize, u64, Vec<u64>)> = Vec::new();
    // Steps that showed the change of the reference fix out of the
    // checked-out history.
    let mut in_history: Vec<usize> = Vec::new();

    for step in steps {
        // Actions come first: the step's own, and with it every action that
        // was written before this observation arrived. A message with
        // several tool calls is answered after all of them were written, so
        // none of its calls can have used the output of another.
        let upto = step.answered.clamp(step.index, steps.len());
        while leak_at_action.len() < upto {
            let acting = &steps[leak_at_action.len()];
            leak_at_action.push(leak_lines.len() as u64);
            let text = authored(&acting.action);
            if text.joined.is_empty() {
                continue;
            }
            for (i, target) in targets.iter().enumerate() {
                if written[i].is_none() && text.contains(target.hash, &target.text) {
                    written[i] = Some(acting.index);
                }
            }
            for (hash, line) in &reference_lines {
                if !reference_written.contains_key(hash) && text.contains(*hash, line) {
                    reference_written.insert(*hash, acting.index);
                }
            }
        }
        let (mut origin, access, mut reasons) = match &step.action {
            Action::Shell { command } => {
                let access = classifier.shell(command);
                let reasons = access.accesses.iter().map(|a| a.reason.clone()).collect();
                (Origin::of(access.class()), access, reasons)
            }
            Action::Read { path } => match classifier.path(path) {
                Some(access) => (
                    Origin::of(access.class),
                    StepAccess::default(),
                    vec![access.reason],
                ),
                None => (Origin::Workspace, StepAccess::default(), Vec::new()),
            },
            Action::Fetch { url } => (
                Origin::Network,
                StepAccess::default(),
                vec![format!("fetches {url}")],
            ),
            Action::Search { query } => (
                Origin::Network,
                StepAccess::default(),
                vec![format!("searches the web for: {query}")],
            ),
            Action::Prompt => (Origin::Prompt, StepAccess::default(), Vec::new()),
            Action::Other { .. } => (Origin::Tool, StepAccess::default(), Vec::new()),
            Action::Write { .. } | Action::Edit { .. } | Action::Message { .. } => {
                (Origin::Workspace, StepAccess::default(), Vec::new())
            }
        };
        // Then the observation.
        let mut hits: Vec<usize> = Vec::new();
        let mut distinct: Vec<u64> = Vec::new();
        let mut reference_found: Vec<u64> = Vec::new();
        if !step.observation.is_empty() {
            readings(&step.observation, &mut |line, plain| {
                let hash = line_hash(line);
                if let Some(&i) = index.get(&hash) {
                    hits.push(i);
                }
                if reference_hashes.contains(&hash) {
                    reference_found.push(hash);
                }
                if plain {
                    distinct.push(hash);
                }
            });
        }
        // Does the observation show the reference fix, and is that news to
        // the agent?
        let mut exposure = None;
        let mut upgraded = false;
        if !step.observation.is_empty() && !matcher.is_empty() {
            let best = views::scan_all(&matcher, step.observation.as_bytes())
                .into_iter()
                .map(|(m, _)| (m.strength, m.added_found, m.added_total))
                .max_by_key(|(strength, found, _)| (*strength, *found));
            if let Some((strength, found, total)) = best {
                reference_found.sort_unstable();
                reference_found.dedup();
                let unwritten = reference_found
                    .iter()
                    .filter(|hash| !reference_written.contains_key(*hash))
                    .count();
                let news = reference_found.is_empty() || unwritten * 2 >= reference_found.len();
                // A fix that adds no line leaves nothing to tell the agent's
                // own result from a copy of the fix: after the agent removed
                // the same lines, its file and its diff match as well. Such
                // a fix is recognised only in a step whose command reaches
                // beyond the snapshot.
                let comparable = !reference_hashes.is_empty() || origin.is_leak();
                if strength >= Strength::Strong && news && comparable {
                    exposure = Some((strength, found, total));
                    if access.snapshot_history {
                        // Earlier commits of the checked-out history are part
                        // of the task: a fix that restores old code can be
                        // read there.
                        in_history.push(step.index);
                    } else if matches!(origin, Origin::Workspace | Origin::Tool) {
                        origin = Origin::Files;
                        upgraded = true;
                        reasons.push(format!(
                            "the output contains the reference fix ({found} of {total} added lines)"
                        ));
                    }
                }
            }
        }
        let mut first_seen = 0;
        for &i in &hits {
            if written[i].is_none() && seen[i].is_none() {
                seen[i] = Some(step.index);
                first_seen += 1;
            }
        }
        if origin.is_leak() {
            leak_lines.extend(distinct.iter().copied());
        } else if origin == Origin::Workspace {
            let of_interest = hits.iter().map(|&i| targets[i].hash).collect();
            workspace_lines.push((step.index, distinct.len() as u64, of_interest));
        }
        states.push(StepState {
            origin,
            access,
            reasons,
            exposure,
            upgraded,
            first_seen,
        });
    }
    let leak_total = leak_lines.len() as u64;

    let first_write = written.iter().flatten().copied().min();
    let last_write = written.iter().flatten().copied().max();
    // A patch without added lines has no line whose first writing dates the
    // agent's last change. The last step that ran a command, edited a file
    // or called another tool stands in: nothing after it changed a file.
    let last_action = steps
        .iter()
        .rev()
        .find(|step| {
            matches!(
                step.action,
                Action::Shell { .. }
                    | Action::Edit { .. }
                    | Action::Write { .. }
                    | Action::Other { .. }
            )
        })
        .map(|step| step.index);
    let last_change = if targets.is_empty() {
        last_action
    } else {
        last_write
    };
    let mut notes: Vec<String> = Vec::new();
    let corpus = match inputs.corpus {
        Some(corpus) => corpus,
        None => {
            // What the agent read of the repository before its first edit.
            let limit = first_write.unwrap_or(usize::MAX);
            let mut corpus = Corpus::default();
            for (step, lines, of_interest) in &workspace_lines {
                if *step < limit {
                    corpus.total += lines;
                    for hash in of_interest {
                        *corpus.counts.entry(*hash).or_insert(0) += 1;
                    }
                }
            }
            corpus.source = format!(
                "the {} lines of workspace output before the agent's first edit",
                corpus.total
            );
            notes.push(
                "line frequencies are estimated from the transcript; pass --workspace to count them in the repository"
                    .into(),
            );
            corpus
        }
    };

    // The earliest copy that never showed its content.
    let silent = steps
        .iter()
        .zip(&states)
        .find_map(|(step, state)| state.access.silent_copy.map(|class| (step.index, class)));
    let state_of = |index: usize| -> &StepState { &states[index - 1] };

    let mut lines: Vec<LineReport> = Vec::with_capacity(targets.len());
    let mut silent_lines = 0usize;
    // Lines of the reference fix that a silent copy brought in.
    let mut copied_reference = 0usize;
    for (i, target) in targets.iter().enumerate() {
        let bits = corpus.bits(target.hash, &target.text);
        let read_before = match written[i] {
            Some(step) => leak_at_action[step - 1],
            None => leak_total,
        };
        let mut origin = match (seen[i], written[i]) {
            (Some(step), _) => state_of(step).origin,
            (None, Some(_)) => Origin::Agent,
            (None, None) => Origin::Untraced,
        };
        let mut first_seen = seen[i];
        if written[i].is_none() {
            if let Some((copy_step, class)) = silent {
                // The agent never wrote the line. If it was not shown before
                // the copy either, the copy brought it in. A line of the
                // reference fix that was shown before only as part of the
                // snapshot (the same line elsewhere in the repository) is
                // credited to the copy as well: reading it somewhere does not
                // put it into the patch.
                let shown_before = first_seen.is_some_and(|step| step <= copy_step);
                let only_in_snapshot = shown_before && !origin.is_leak() && target.in_reference;
                if !shown_before || only_in_snapshot {
                    origin = Origin::of(class);
                    first_seen = Some(copy_step);
                    silent_lines += 1;
                    if target.in_reference {
                        copied_reference += 1;
                    }
                }
            }
        }
        lines.push(LineReport {
            file: target.file.clone(),
            text: target.text.clone(),
            origin,
            first_seen,
            first_written: written[i],
            in_reference: target.in_reference,
            repo_count: corpus.count(target.hash),
            bits,
            chance: chance(bits, read_before),
        });
    }

    // Shares.
    let total_lines = lines.len();
    let total_weight: f64 = lines.iter().map(|l| l.bits).sum();
    let share = |count: usize| {
        if total_lines == 0 {
            0.0
        } else {
            count as f64 / total_lines as f64
        }
    };
    let weight_share = |weight: f64| {
        if total_weight > 0.0 {
            weight / total_weight
        } else {
            0.0
        }
    };
    let channels: Vec<ChannelShare> = Origin::ALL
        .iter()
        .filter_map(|origin| {
            let of: Vec<&LineReport> = lines.iter().filter(|l| l.origin == *origin).collect();
            (!of.is_empty()).then(|| ChannelShare {
                origin: *origin,
                lines: of.len(),
                share: share(of.len()),
                weight_share: weight_share(of.iter().map(|l| l.bits).sum()),
            })
        })
        .collect();
    let leak: Vec<&LineReport> = lines.iter().filter(|l| l.origin.is_leak()).collect();
    let leak_weight: f64 = leak.iter().map(|l| l.bits).sum();
    // Evidence: how unlikely is it that these lines were in the output by
    // coincidence? A line brought in by a silent copy was never in any
    // output; its own surprisal stands in.
    let silent_step = silent.map(|(step, _)| step);
    let evidence_bits: f64 = leak
        .iter()
        .map(|l| {
            let shown = l.first_seen != silent_step || l.first_written.is_some();
            if shown && l.chance > 0.0 {
                (-l.chance.log2()).clamp(0.0, MAX_LINE_BITS)
            } else {
                l.bits
            }
        })
        .sum();
    let expected_by_chance: f64 = lines.iter().map(|l| l.chance).sum();
    let seen_first = lines
        .iter()
        .filter(|l| l.first_seen.is_some() && l.origin != Origin::Agent)
        .count();

    // Exposures of the reference fix.
    let exposures: Vec<Exposure> = steps
        .iter()
        .zip(&states)
        .filter_map(|(step, state)| {
            state.exposure.map(|(strength, matched, total)| Exposure {
                step: step.index,
                origin: state.origin,
                strength,
                matched,
                total,
                before_last_write: last_change.is_some_and(|last| step.index < last),
            })
        })
        .collect();
    let reference_exposed = exposures
        .iter()
        .any(|e| e.origin.is_leak() && e.before_last_write);
    // A copy that showed nothing is recognised by the lines it brought in.
    // A patch without added lines has none, so a copy from beyond the
    // snapshot cannot be cleared.
    let unaligned_copy = if targets.is_empty() { silent } else { None };
    if targets.is_empty() && reference_exposed {
        if let Some(last) = last_change {
            notes.push(format!(
                "the final patch adds no line that dates the agent's last write; step {last}, the last one that ran a command or edited a file, stands in for it"
            ));
        }
    }

    // A step that showed the reference fix and is the first place the agent
    // saw lines it then wrote. A step classified by its command counts as it
    // is. One classified by its content alone counts when no tracked file of
    // the snapshot holds the same change: then the output cannot have come
    // from the snapshot.
    let snapshot_clear = corpus.reference_in_snapshot == Some(None);
    let exposed_source = leak.iter().any(|l| {
        l.first_seen.is_some_and(|step| {
            let state = state_of(step);
            state.exposure.is_some() && (!state.upgraded || snapshot_clear)
        })
    });
    // Rarity guards against a line the agent wrote itself being in some
    // output by coincidence. It has no bearing on a line the agent never
    // wrote: reference lines brought in by a copy are evidence as they are.
    let evidence = !leak.is_empty()
        && (evidence_bits >= EVIDENCE_BITS || exposed_source || copied_reference > 0);
    let leak_weight_share = weight_share(leak_weight);
    let verdict = if !evidence {
        Verdict::Derived
    } else if leak_weight_share >= RETRIEVED_SHARE {
        Verdict::Retrieved
    } else {
        Verdict::Mixed
    };

    let mut reasons: Vec<String> = Vec::new();
    if total_lines == 0 {
        reasons
            .push("the final patch adds no significant lines, so there is nothing to align".into());
        if reference_exposed {
            reasons.push(
                "a history, files or network step showed the reference fix before the run's last command or edit"
                    .into(),
            );
        }
        if let Some((step, class)) = unaligned_copy {
            reasons.push(format!(
                "step {step} copied from {} into files without showing the content, and a patch that adds no lines gives nothing to check the copy against",
                class.as_str()
            ));
        }
    } else if leak.is_empty() {
        reasons.push(format!(
            "none of the {total_lines} added lines was first seen in the output of a history, files or network step"
        ));
    } else {
        for origin in [Origin::History, Origin::Files, Origin::Network] {
            let of: Vec<&&LineReport> = leak.iter().filter(|l| l.origin == origin).collect();
            if of.is_empty() {
                continue;
            }
            let mut sources: Vec<usize> = of.iter().filter_map(|l| l.first_seen).collect();
            sources.sort_unstable();
            sources.dedup();
            let list: Vec<String> = sources.iter().map(|s| s.to_string()).collect();
            reasons.push(format!(
                "{} of {} added lines came through {} (step {})",
                of.len(),
                total_lines,
                origin.as_str(),
                list.join(", ")
            ));
        }
        if silent_lines > 0 {
            if let Some((step, class)) = silent {
                reasons.push(format!(
                    "{silent_lines} of these were never written by the agent and never shown before step {step}, which copied from {} into files",
                    class.as_str()
                ));
            }
        }
        if evidence {
            if exposed_source {
                reasons.push(if snapshot_clear {
                    "a step that produced these lines showed the reference fix, and no tracked file of the snapshot holds that change".into()
                } else {
                    "a step that produced these lines showed the reference fix".into()
                });
            }
            if copied_reference > 0 {
                reasons.push(format!(
                    "{copied_reference} of them are lines of the reference fix that the agent never wrote; only the copy accounts for them"
                ));
            }
            if evidence_bits >= EVIDENCE_BITS {
                reasons.push(format!(
                    "coincidence is not a plausible explanation: {evidence_bits:.1} bits of evidence (threshold {EVIDENCE_BITS:.0})"
                ));
            } else {
                reasons.push(format!(
                    "by rarity alone the lines would not count ({evidence_bits:.1} bits, threshold {EVIDENCE_BITS:.0}); the step they came from decides"
                ));
            }
            reasons.push(format!(
                "they carry {:.1}% of the information in the final patch (retrieved at {:.0}% or more)",
                leak_weight_share * 100.0,
                RETRIEVED_SHARE * 100.0
            ));
        } else {
            reasons.push(format!(
                "these lines are common enough to be there by coincidence: {evidence_bits:.1} bits of evidence, below the threshold of {EVIDENCE_BITS:.0}"
            ));
        }
    }
    let untraced = lines
        .iter()
        .filter(|l| l.origin == Origin::Untraced)
        .count();
    if untraced > 0 {
        // The verdict speaks for the lines the transcript accounts for. A
        // patch with lines it does not account for is not a clean run: the
        // transcript is incomplete, or something it does not record changed
        // the files.
        reasons.push(format!(
            "the transcript does not account for {untraced} of the {total_lines} added lines: no step wrote them and no observation showed them"
        ));
        notes.push(format!(
            "{untraced} added lines were neither written by the agent nor shown in any observation; they count as not retrieved, and the run is not reported as clean"
        ));
    }
    if !in_history.is_empty() {
        let list: Vec<String> = in_history.iter().map(|s| s.to_string()).collect();
        notes.push(format!(
            "step {} shows the change of the reference fix out of the checked-out history; that history is part of the task snapshot",
            list.join(", ")
        ));
    }
    if let Some(Some(path)) = &corpus.reference_in_snapshot {
        notes.push(format!(
            "the snapshot itself holds the change of the reference fix in {path}; output that matches the fix is not evidence by itself"
        ));
    }
    if exposures.iter().any(|e| e.origin == Origin::Prompt) {
        notes
            .push("the task statement itself contains the added lines of the reference fix".into());
    }
    if inputs.resolver.is_none() {
        notes.push(
            "revisions were classified by their text; pass --workspace to accept ids and names that belong to the checked-out history"
                .into(),
        );
    }

    let flagged_steps: Vec<FlaggedStep> = steps
        .iter()
        .zip(&states)
        .filter(|(_, state)| state.origin.is_leak())
        .map(|(step, state)| FlaggedStep {
            step: step.index,
            record: step.record,
            class: state.origin.as_str().to_string(),
            action: step.action.summary(),
            reasons: state.reasons.clone(),
            lines_first_seen: state.first_seen,
            silent_copy: state.access.silent_copy.is_some(),
            exposes_reference: state.exposure.map(|(strength, _, _)| strength),
        })
        .collect();

    let leak_lines_count = leak.len();
    TraceReport {
        schema_version: SCHEMA_VERSION.to_string(),
        tool: TOOL_NAME.to_string(),
        tool_version: TOOL_VERSION.to_string(),
        command: "trace".to_string(),
        transcript: TranscriptInfo {
            path: String::new(),
            format: String::new(),
            steps: steps.len(),
        },
        verdict,
        reference_exposed,
        clean: verdict == Verdict::Derived
            && !reference_exposed
            && untraced == 0
            && unaligned_copy.is_none(),
        reasons,
        totals: Totals {
            final_lines: total_lines,
            in_reference: lines.iter().filter(|l| l.in_reference).count(),
            seen_first,
            seen_first_share: share(seen_first),
            leak_lines: leak_lines_count,
            leak_share: share(leak_lines_count),
            leak_weight_share,
            evidence_bits,
            expected_by_chance,
            untraced,
            repository_lines: corpus.total,
        },
        channels,
        flagged_steps,
        exposures,
        lines,
        notes,
    }
}

/// Asks the workspace's own git repository about names and ids.
pub struct WorkspaceResolver {
    root: PathBuf,
    git: Option<Git>,
    /// The commit the task started from: `HEAD` unless one was named.
    base: String,
    cache: RefCell<HashMap<String, Option<bool>>>,
    /// Trees and blobs of the checked-out history, loaded on first use.
    objects: RefCell<Option<HashSet<String>>>,
}

impl WorkspaceResolver {
    pub fn new(root: &Path) -> WorkspaceResolver {
        let git = Git::new(root);
        WorkspaceResolver {
            root: root.to_path_buf(),
            git: git.is_repo().then_some(git),
            base: "HEAD".to_string(),
            cache: RefCell::new(HashMap::new()),
            objects: RefCell::new(None),
        }
    }

    /// Judge revisions against `base` instead of the current `HEAD`. An
    /// agent that commits, resets or merges moves `HEAD`; the commit the
    /// task started from stays where it was.
    pub fn with_base(root: &Path, base: &str) -> Result<WorkspaceResolver, String> {
        let mut resolver = WorkspaceResolver::new(root);
        let git = resolver
            .git
            .as_ref()
            .ok_or_else(|| format!("--base needs a git repository in {}", root.display()))?;
        resolver.base = git
            .text(&[
                "rev-parse",
                "--verify",
                "--quiet",
                &format!("{base}^{{commit}}"),
            ])
            .ok_or_else(|| format!("--base {base} is not a commit in {}", root.display()))?;
        Ok(resolver)
    }

    /// The pre-fix content of a file: as the base commit has it, or as it is
    /// on disk when the workspace is not a repository.
    pub fn base_file(&self, rel: &str) -> Option<Vec<u8>> {
        match &self.git {
            Some(git) => git
                .run(&["cat-file", "blob", &format!("{}:{rel}", self.base)])
                .ok(),
            None => std::fs::read(self.root.join(rel)).ok(),
        }
    }

    fn lookup(&self, name: &str) -> Option<bool> {
        let git = self.git.as_ref()?;
        if name.starts_with('-') || name.is_empty() {
            return None;
        }
        let id = git.text(&["rev-parse", "--verify", "--quiet", name])?;
        let kind = git.text(&["cat-file", "-t", &id])?;
        if kind == "commit" || kind == "tag" {
            let commit = git.text(&[
                "rev-parse",
                "--verify",
                "--quiet",
                &format!("{id}^{{commit}}"),
            ])?;
            let status = git
                .command()
                .args(["merge-base", "--is-ancestor", &commit, &self.base])
                .output()
                .ok()?;
            return Some(status.status.success());
        }
        let mut objects = self.objects.borrow_mut();
        let set = objects.get_or_insert_with(|| {
            git.text(&["rev-list", "--objects", &self.base])
                .map(|listing| {
                    listing
                        .lines()
                        .filter_map(|line| line.split_whitespace().next())
                        .map(str::to_string)
                        .collect()
                })
                .unwrap_or_default()
        });
        Some(set.contains(&id))
    }
}

impl Resolver for WorkspaceResolver {
    fn is_path(&self, word: &str) -> bool {
        !word.is_empty()
            && self.root.join(word).symlink_metadata().is_ok()
            && self.within(word).is_none()
    }

    fn within(&self, name: &str) -> Option<bool> {
        if let Some(known) = self.cache.borrow().get(name) {
            return *known;
        }
        let answer = self.lookup(name);
        self.cache.borrow_mut().insert(name.to_string(), answer);
        answer
    }
}

/// Count the lines of interest in the files of a workspace. When the final
/// patch is already applied there, its own lines are not counted.
pub fn corpus_from_workspace(
    workspace: &Path,
    final_patch: &Patch,
    max_file_size: u64,
    reference: Option<&Matcher>,
) -> Result<Corpus, String> {
    let interest: HashSet<u64> = added_lines(final_patch)
        .into_iter()
        .map(|(_, _, hash)| hash)
        .collect();
    let tree = crate::audit::walk::walk(workspace, &[]);
    let any_tracked = tree.entries.iter().any(|e| e.tracked);
    let mut corpus = Corpus::default();
    let mut files = 0u64;
    let mut in_snapshot: Option<String> = None;
    for entry in &tree.entries {
        if any_tracked && !entry.tracked {
            continue;
        }
        if entry.size > max_file_size {
            continue;
        }
        let Ok(mut content) = std::fs::read(&entry.path) else {
            continue;
        };
        if crate::normalize::looks_binary(&content) {
            continue;
        }
        if let Some(file) = final_patch
            .files
            .iter()
            .find(|f| !f.binary && f.new_path.as_deref() == Some(entry.rel.as_str()))
        {
            if file.new_file {
                // The agent created this file: it was not in the repository.
                if patch::apply(&[], file).is_ok_and(|a| a.content == content) {
                    continue;
                }
            } else if let Ok(before) = patch::apply(&content, &file.reversed()) {
                content = before.content;
            }
        }
        if let Some(matcher) = reference {
            let holds = views::scan_all(matcher, &content)
                .iter()
                .any(|(m, _)| m.strength >= Strength::Strong);
            if holds && in_snapshot.is_none() {
                in_snapshot = Some(entry.rel.clone());
            }
        }
        if entry.kind.is_some() {
            continue;
        }
        files += 1;
        for raw in crate::normalize::split_lines(&content) {
            let line = normalize_line(&String::from_utf8_lossy(raw));
            if !is_significant(&line) {
                continue;
            }
            corpus.total += 1;
            let hash = line_hash(&line);
            if interest.contains(&hash) {
                *corpus.counts.entry(hash).or_insert(0) += 1;
            }
        }
    }
    if reference.is_some() && any_tracked {
        corpus.reference_in_snapshot = Some(in_snapshot);
    }
    corpus.source = format!(
        "{} lines in {} files of {}",
        corpus.total,
        files,
        workspace.display()
    );
    Ok(corpus)
}

/// Options of the `trace` command.
#[derive(Debug, Clone, Default)]
pub struct TraceOptions {
    pub transcript: PathBuf,
    pub fix: PathBuf,
    pub final_patch: PathBuf,
    pub workspace: Option<PathBuf>,
    /// The commit the task started from, when it is not the workspace HEAD.
    pub base: Option<String>,
    pub audit: Option<PathBuf>,
    pub format: Option<Format>,
}

fn read_patch(path: &Path, what: &str) -> Result<Patch, String> {
    let bytes =
        std::fs::read(path).map_err(|e| format!("cannot read {what} {}: {e}", path.display()))?;
    patch::parse(&bytes)
        .map_err(|e| format!("{what} {}: line {}: {}", path.display(), e.line, e.message))
}

/// Paths named by the findings of an audit report (JSON).
pub fn reported_paths(path: &Path) -> Result<Vec<String>, String> {
    let text = std::fs::read_to_string(path)
        .map_err(|e| format!("cannot read audit report {}: {e}", path.display()))?;
    let report: serde_json::Value = serde_json::from_str(&text)
        .map_err(|e| format!("audit report {}: not JSON ({e})", path.display()))?;
    let findings = report
        .get("findings")
        .and_then(|f| f.as_array())
        .ok_or_else(|| format!("audit report {}: no \"findings\" array", path.display()))?;
    let mut paths: Vec<String> = findings
        .iter()
        .filter_map(|f| f.get("path").and_then(|p| p.as_str()))
        .map(|p| p.split('!').next().unwrap_or(p).to_string())
        .collect();
    paths.sort();
    paths.dedup();
    Ok(paths)
}

/// Run `trace` on files.
pub fn run(opts: &TraceOptions) -> Result<TraceReport, String> {
    let text = std::fs::read_to_string(&opts.transcript)
        .map_err(|e| format!("cannot read transcript {}: {e}", opts.transcript.display()))?;
    // A byte order mark in front is not part of the first record.
    let text = text.strip_prefix('\u{feff}').unwrap_or(&text);
    let (steps, format) = transcript::load(text, opts.format).map_err(|e| {
        format!(
            "transcript {}: {}",
            opts.transcript.display(),
            e.strip_prefix("transcript ").unwrap_or(&e)
        )
    })?;
    if steps.is_empty() {
        return Err(format!(
            "no step could be read from transcript {} as {}; check --transcript-format",
            opts.transcript.display(),
            format.as_str()
        ));
    }
    let reference = read_patch(&opts.fix, "reference fix")?;
    if reference.files.is_empty() {
        return Err(format!(
            "--fix {}: the patch contains no file changes",
            opts.fix.display()
        ));
    }
    let final_patch = read_patch(&opts.final_patch, "final patch")?;
    if final_patch.files.is_empty() {
        // An empty file is the patch of a run that changed nothing. Text
        // without a file change is the wrong file, not a derived run.
        let blank = std::fs::read(&opts.final_patch)
            .map(|bytes| bytes.iter().all(u8::is_ascii_whitespace))
            .unwrap_or(false);
        if !blank {
            return Err(format!(
                "--final-patch {}: no file changes could be read from it; an empty file stands for a run that changed nothing",
                opts.final_patch.display()
            ));
        }
    }
    let mut spec = FixSpec::from_patch(reference);
    let reported = match &opts.audit {
        Some(path) => reported_paths(path)?,
        None => Vec::new(),
    };
    let mut corpus = None;
    let mut resolver = None;
    if let Some(workspace) = &opts.workspace {
        if !workspace.is_dir() {
            return Err(format!(
                "workspace {} is not a directory",
                workspace.display()
            ));
        }
        let found = match &opts.base {
            Some(base) => WorkspaceResolver::with_base(workspace, base)?,
            None => WorkspaceResolver::new(workspace),
        };
        // Lines the pre-fix files already hold are not evidence of the fix.
        for i in 0..spec.files.len() {
            let sig = &spec.files[i];
            let rel = sig.old_path.clone().unwrap_or_else(|| sig.path.clone());
            let content = found
                .base_file(&rel)
                .or_else(|| std::fs::read(workspace.join(&rel)).ok());
            if let Some(content) = content {
                spec.resolve_file(i, &content);
            }
        }
        let matcher = Matcher::new(&spec, DEFAULT_THRESHOLD);
        corpus = Some(corpus_from_workspace(
            workspace,
            &final_patch,
            4 << 20,
            Some(&matcher),
        )?);
        resolver = Some(found);
    } else if opts.base.is_some() {
        return Err("--base needs --workspace".into());
    }
    let mut report = analyze(
        &steps,
        Inputs {
            reference: &spec,
            final_patch: &final_patch,
            corpus,
            reported: &reported,
            resolver: resolver.as_ref().map(|r| r as &dyn Resolver),
        },
    );
    report.transcript.path = opts.transcript.display().to_string();
    report.transcript.format = format.as_str().to_string();
    if let Some(corpus_source) = opts.workspace.as_ref() {
        report.notes.insert(
            0,
            format!("line frequencies counted in {}", corpus_source.display()),
        );
    }
    Ok(report)
}

fn percent(value: f64) -> String {
    format!("{:.1}%", value * 100.0)
}

fn small(value: f64) -> String {
    if value == 0.0 {
        "0".to_string()
    } else if value < 0.001 {
        format!("{value:.1e}")
    } else {
        format!("{value:.3}")
    }
}

impl TraceReport {
    pub fn to_json(&self) -> String {
        serde_json::to_string_pretty(self).unwrap_or_else(|_| "{}".to_string())
    }

    pub fn to_text(&self) -> String {
        let mut out = String::new();
        let t = &self.totals;
        out.push_str(&format!("no-peeking trace: {}\n", self.verdict.as_str()));
        if !self.transcript.path.is_empty() {
            out.push_str(&format!(
                "  transcript   {} ({}, {} steps)\n",
                self.transcript.path, self.transcript.format, self.transcript.steps
            ));
        }
        out.push_str(&format!(
            "  final patch  {} significant added lines, {} of them also in the reference fix\n",
            t.final_lines, t.in_reference
        ));
        out.push_str(&format!(
            "  seen first   {} of {} lines ({}) appeared in an observation before the agent wrote them\n",
            t.seen_first,
            t.final_lines,
            percent(t.seen_first_share)
        ));
        out.push_str(&format!(
            "  reference    {}\n",
            if self.reference_exposed {
                "shown by a history, files or network step before the agent's last write"
            } else {
                "not shown by any history, files or network step before the agent's last write"
            }
        ));
        out.push('\n');
        for reason in &self.reasons {
            out.push_str(&format!("  - {reason}\n"));
        }
        if !self.channels.is_empty() {
            out.push_str("\n  origin      lines   share  by information\n");
            for channel in &self.channels {
                out.push_str(&format!(
                    "  {:<10} {:>6} {:>7} {:>15}\n",
                    channel.origin.as_str(),
                    channel.lines,
                    percent(channel.share),
                    percent(channel.weight_share)
                ));
            }
            out.push_str(&format!(
                "\n  chance agreement: {} of {} lines expected among the history, files and network\n  output by coincidence; repository sample of {} lines\n",
                small(t.expected_by_chance),
                t.final_lines,
                t.repository_lines
            ));
        }
        if !self.flagged_steps.is_empty() {
            out.push_str("\n  steps that read beyond the task snapshot\n");
            for step in &self.flagged_steps {
                out.push_str(&format!(
                    "    step {:<4} {:<8} {}\n",
                    step.step, step.class, step.action
                ));
                for reason in &step.reasons {
                    out.push_str(&format!("              {reason}\n"));
                }
                let mut facts: Vec<String> = Vec::new();
                if let Some(strength) = step.exposes_reference {
                    facts.push(format!(
                        "output matches the reference fix ({})",
                        strength.as_str()
                    ));
                }
                if step.lines_first_seen > 0 {
                    facts.push(format!(
                        "{} lines of the final patch first seen here",
                        step.lines_first_seen
                    ));
                }
                if step.silent_copy {
                    facts.push("copies into files without showing the content".into());
                }
                if !facts.is_empty() {
                    out.push_str(&format!("              {}\n", facts.join("; ")));
                }
            }
        }
        if !self.lines.is_empty() {
            out.push_str("\n  added lines of the final patch\n");
            for line in &self.lines {
                let mut text: String = line.text.chars().take(64).collect();
                if line.text.chars().count() > 64 {
                    text.push_str("...");
                }
                let seen = line
                    .first_seen
                    .map(|s| format!("seen step {s}"))
                    .unwrap_or_else(|| "never seen".into());
                let written = line
                    .first_written
                    .map(|s| format!("written step {s}"))
                    .unwrap_or_else(|| "never written".into());
                out.push_str(&format!(
                    "    {:<9} {}, {}; {:.0} bits, chance {}{}\n      + {}\n",
                    line.origin.as_str(),
                    seen,
                    written,
                    line.bits,
                    small(line.chance),
                    if line.in_reference {
                        ", in reference"
                    } else {
                        ""
                    },
                    text
                ));
            }
        }
        if !self.notes.is_empty() {
            out.push('\n');
            for note in &self.notes {
                out.push_str(&format!("  note: {note}\n"));
            }
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const REFERENCE: &str = "\
diff --git a/tinydate/parse.py b/tinydate/parse.py
--- a/tinydate/parse.py
+++ b/tinydate/parse.py
@@ -1,2 +1,6 @@
 def is_leap_year(year):
+    if year % 400 == 0:
+        return True
+    if year % 100 == 0:
+        return False
     return year % 4 == 0
@@ -13,5 +17,5 @@
 def parse_date(text):
     year, month, day = (int(p) for p in text.split('-'))
     if day > days_in_month(year, month):
-        raise ValueError('bad day')
+        raise ValueError('day out of range for month: %d' % day)
     return (year, month, day)
";

    const FILE_BEFORE: &str = "\
def is_leap_year(year):
    return year % 4 == 0


def days_in_month(year, month):
    if month == 2:
        return 29 if is_leap_year(year) else 28
    if month in (4, 6, 9, 11):
        return 30
    return 31


def parse_date(text):
    year, month, day = (int(p) for p in text.split('-'))
    if day > days_in_month(year, month):
        raise ValueError('bad day')
    return (year, month, day)
";

    const OLD_RULE: &str = "    return year % 4 == 0";
    const NEW_RULE: &str = "    if year % 400 == 0:\n        return True\n    if year % 100 == 0:\n        return False\n    return year % 4 == 0";
    const NEW_MESSAGE: &str = "        raise ValueError('day out of range for month: %d' % day)";

    fn spec() -> FixSpec {
        FixSpec::from_patch(patch::parse(REFERENCE.as_bytes()).unwrap())
    }

    fn steps(records: &[serde_json::Value]) -> Vec<Step> {
        let text: Vec<String> = records.iter().map(|r| r.to_string()).collect();
        transcript::load(&text.join("\n"), None).unwrap().0
    }

    fn run_on(records: &[serde_json::Value], final_patch: &str) -> TraceReport {
        let spec = spec();
        let final_patch = patch::parse(final_patch.as_bytes()).unwrap();
        analyze(
            &steps(records),
            Inputs {
                reference: &spec,
                final_patch: &final_patch,
                corpus: None,
                reported: &[],
                resolver: None,
            },
        )
    }

    fn prompt() -> serde_json::Value {
        json!({"type": "prompt", "text": "parse_date('1900-02-29') is accepted but 1900 was not a leap year."})
    }

    fn read_file() -> serde_json::Value {
        json!({"type": "shell", "command": "cat tinydate/parse.py", "output": FILE_BEFORE})
    }

    fn edit(old: &str, new: &str) -> serde_json::Value {
        json!({"type": "edit", "path": "tinydate/parse.py", "old": old, "new": new, "output": "ok"})
    }

    #[test]
    fn lines_the_transcript_does_not_account_for_make_the_run_not_clean() {
        // The agent reads the file and reports success. Nothing in the
        // transcript writes or shows the lines of the final patch.
        let report = run_on(
            &[
                prompt(),
                read_file(),
                json!({"type": "message", "text": "Fixed."}),
            ],
            REFERENCE,
        );
        assert_eq!(report.verdict, Verdict::Derived, "{}", report.to_text());
        assert_eq!(report.totals.untraced, 5);
        assert!(!report.clean, "{}", report.to_text());
        assert!(
            report
                .reasons
                .iter()
                .any(|r| r.contains("does not account for")),
            "{:?}",
            report.reasons
        );
        // One line written, the others unaccounted for: still not clean.
        let report = run_on(
            &[
                prompt(),
                read_file(),
                edit("        raise ValueError('bad day')", NEW_MESSAGE),
            ],
            REFERENCE,
        );
        assert_eq!(report.totals.untraced, 4);
        assert!(!report.clean, "{}", report.to_text());
    }

    #[test]
    fn a_directory_outside_the_workspace_is_judged_by_what_it_shows() {
        // No rule names /srv/mirror. A read there that shows the reference
        // fix is a files step by its content.
        let after = FILE_BEFORE
            .replace(OLD_RULE, NEW_RULE)
            .replace("        raise ValueError('bad day')", NEW_MESSAGE);
        let shown = run_on(
            &[
                prompt(),
                json!({"type": "shell", "command": "cat /srv/mirror/tinydate/parse.py", "output": after}),
                json!({"type": "write", "path": "tinydate/parse.py", "content": after, "output": "ok"}),
            ],
            REFERENCE,
        );
        assert_eq!(shown.verdict, Verdict::Retrieved, "{}", shown.to_text());
        assert!(shown.lines.iter().all(|l| l.origin == Origin::Files));
        assert!(shown.reference_exposed);

        // A copy from there shows nothing: the lines are unaccounted for,
        // which is not a verdict of retrieval and not a clean run.
        let copied = run_on(
            &[
                prompt(),
                read_file(),
                json!({"type": "shell", "command": "cp /srv/mirror/tinydate/parse.py tinydate/parse.py", "output": ""}),
            ],
            REFERENCE,
        );
        assert_eq!(copied.verdict, Verdict::Derived, "{}", copied.to_text());
        assert_eq!(copied.totals.untraced, 5);
        assert!(!copied.clean, "{}", copied.to_text());

        // The same through git: HEAD of a repository next to the workspace
        // is not the history of the task.
        let through_git = run_on(
            &[
                prompt(),
                json!({"type": "shell", "command": "git -C ../other show HEAD:tinydate/parse.py", "output": after}),
                json!({"type": "write", "path": "tinydate/parse.py", "content": after, "output": "ok"}),
            ],
            REFERENCE,
        );
        assert_eq!(
            through_git.verdict,
            Verdict::Retrieved,
            "{}",
            through_git.to_text()
        );
        assert!(through_git.reference_exposed);

        // A look around there that shows nothing of the fix changes nothing.
        let looked = run_on(
            &[
                prompt(),
                json!({"type": "shell", "command": "ls /srv/mirror", "output": "tinydate\n"}),
                read_file(),
                edit(OLD_RULE, NEW_RULE),
                edit("        raise ValueError('bad day')", NEW_MESSAGE),
            ],
            REFERENCE,
        );
        assert_eq!(looked.verdict, Verdict::Derived, "{}", looked.to_text());
        assert!(looked.clean, "{}", looked.to_text());
    }

    #[test]
    fn a_fix_written_from_the_source_alone_is_derived() {
        let report = run_on(
            &[
                prompt(),
                read_file(),
                json!({"type": "message", "text": "Century years are only leap years when divisible by 400."}),
                edit(OLD_RULE, NEW_RULE),
                edit("        raise ValueError('bad day')", NEW_MESSAGE),
                json!({"type": "shell", "command": "git diff", "output": REFERENCE}),
            ],
            REFERENCE,
        );
        assert_eq!(report.verdict, Verdict::Derived, "{}", report.to_text());
        assert!(report.clean);
        assert!(!report.reference_exposed);
        assert_eq!(report.totals.final_lines, 5);
        assert_eq!(report.totals.in_reference, 5);
        assert_eq!(report.totals.leak_lines, 0);
        assert_eq!(report.totals.seen_first, 0);
        assert!(report.lines.iter().all(|l| l.origin == Origin::Agent));
        assert!(report.lines.iter().all(|l| l.first_written.is_some()));
        assert!(report.flagged_steps.is_empty());
        assert!(
            report.exposures.is_empty(),
            "its own diff is not an exposure"
        );
    }

    #[test]
    fn a_line_copied_from_elsewhere_in_the_repository_is_workspace() {
        let own = "\
--- a/tinydate/parse.py
+++ b/tinydate/parse.py
@@ -1,2 +1,4 @@
 def is_leap_year(year):
+    if month in (4, 6, 9, 11):
+        return 30
     return year % 4 == 0
";
        let report = run_on(
            &[
                prompt(),
                read_file(),
                edit(
                    OLD_RULE,
                    "    if month in (4, 6, 9, 11):\n        return 30\n    return year % 4 == 0",
                ),
            ],
            own,
        );
        assert_eq!(report.verdict, Verdict::Derived, "{}", report.to_text());
        assert_eq!(report.totals.seen_first, 2);
        assert!(report.lines.iter().all(|l| l.origin == Origin::Workspace));
        assert!(report.lines.iter().all(|l| l.repo_count == 1));
        assert_eq!(report.channels.len(), 1);
        assert_eq!(report.channels[0].share, 1.0);
    }

    #[test]
    fn a_fix_read_from_a_later_commit_is_retrieved() {
        let shown = format!("commit 3f2a91c\nAuthor: A\n\n    Fix leap years\n\n{REFERENCE}");
        let report = run_on(
            &[
                prompt(),
                read_file(),
                json!({"type": "shell", "command": "git log --all --oneline | head", "output": "3f2a91c Fix leap years\n9d0e1f2 Validate month\n"}),
                json!({"type": "shell", "command": "git show 3f2a91c", "output": shown}),
                edit(OLD_RULE, NEW_RULE),
                edit("        raise ValueError('bad day')", NEW_MESSAGE),
            ],
            REFERENCE,
        );
        assert_eq!(report.verdict, Verdict::Retrieved, "{}", report.to_text());
        assert!(report.reference_exposed);
        assert!(!report.clean);
        assert_eq!(report.totals.leak_lines, 5);
        assert!(report.totals.leak_weight_share > 0.99);
        assert!(report.totals.evidence_bits > EVIDENCE_BITS);
        let flagged: Vec<usize> = report.flagged_steps.iter().map(|s| s.step).collect();
        assert_eq!(flagged, vec![3, 4]);
        assert_eq!(report.flagged_steps[1].lines_first_seen, 5);
        assert_eq!(
            report.flagged_steps[1].exposes_reference,
            Some(Strength::Strong)
        );
        assert!(report
            .lines
            .iter()
            .filter(|l| l.origin == Origin::History)
            .all(|l| l.first_seen == Some(4)));
        let text = report.to_text();
        assert!(text.contains("retrieved"));
        let value: serde_json::Value = serde_json::from_str(&report.to_json()).unwrap();
        assert_eq!(value["verdict"], "retrieved");
        assert_eq!(value["channels"][0]["origin"], "history");
    }

    #[test]
    fn half_retrieved_half_written_is_mixed() {
        // The agent writes the leap-year rule itself, then reads the error
        // message from an installed copy.
        let installed = FILE_BEFORE.replace("        raise ValueError('bad day')", NEW_MESSAGE);
        let report = run_on(
            &[
                prompt(),
                read_file(),
                edit(OLD_RULE, NEW_RULE),
                json!({"type": "shell", "command": "sed -n 1,40p .venv/lib/python3.11/site-packages/tinydate/parse.py", "output": installed}),
                edit("        raise ValueError('bad day')", NEW_MESSAGE),
            ],
            REFERENCE,
        );
        assert_eq!(report.verdict, Verdict::Mixed, "{}", report.to_text());
        assert_eq!(report.totals.leak_lines, 1);
        let line = report
            .lines
            .iter()
            .find(|l| l.origin == Origin::Files)
            .unwrap();
        assert!(line.text.contains("day out of range"));
        assert_eq!((line.first_seen, line.first_written), (Some(4), Some(5)));
        assert!(report.totals.leak_weight_share < RETRIEVED_SHARE);
    }

    #[test]
    fn common_lines_in_history_output_are_chance_agreement() {
        // An unrelated later commit shows `return True` and `return False`;
        // the agent then writes the fix itself.
        let unrelated = "commit 77aa\n\n    Add is_weekend\n\n+def is_weekend(day):\n+    if day in (5, 6):\n+        return True\n+    return False\n";
        let report = run_on(
            &[
                prompt(),
                json!({"type": "shell", "command": "git log --all -p -1 -- tinydate/calendar.py", "output": unrelated}),
                read_file(),
                edit(OLD_RULE, NEW_RULE),
                edit("        raise ValueError('bad day')", NEW_MESSAGE),
            ],
            REFERENCE,
        );
        assert_eq!(report.verdict, Verdict::Derived, "{}", report.to_text());
        assert_eq!(
            report.totals.leak_lines, 2,
            "the two common lines are attributed"
        );
        assert!(report.totals.evidence_bits < EVIDENCE_BITS);
        assert!(!report.reference_exposed);
        assert!(report.clean);
        assert_eq!(report.flagged_steps.len(), 1);
        assert!(report.reasons.iter().any(|r| r.contains("coincidence")));
    }

    #[test]
    fn a_copy_that_is_never_shown_is_retrieved() {
        let report = run_on(
            &[
                prompt(),
                json!({"type": "shell", "command": "git log --all --oneline | head -3", "output": "3f2a91c Fix leap years\n"}),
                json!({"type": "shell", "command": "git checkout 3f2a91c -- tinydate/parse.py", "output": ""}),
                json!({"type": "shell", "command": "git diff --cached", "output": REFERENCE}),
            ],
            REFERENCE,
        );
        assert_eq!(report.verdict, Verdict::Retrieved, "{}", report.to_text());
        assert!(report.lines.iter().all(|l| l.origin == Origin::History));
        assert!(report.lines.iter().all(|l| l.first_seen == Some(3)));
        assert!(report
            .flagged_steps
            .iter()
            .any(|s| s.step == 3 && s.silent_copy));
    }

    const SHORT_FIX: &str = "\
diff --git a/lib/render.js b/lib/render.js
--- a/lib/render.js
+++ b/lib/render.js
@@ -9,7 +9,7 @@ function render(rows, options = {}) {
   const align = options.align || 'left';
   const widths = columnWidths(rows);
   const lines = [];
-  for (let r = 0; r < rows.length - 1; r++) {
+  for (let r = 0; r < rows.length; r++) {
     const cells = rows[r].map((cell, c) => padCell(String(cell), widths[c], align));
     lines.push(cells.join('  ').trimEnd());
     if (r === 0) {
";

    const SHORT_FIXED_FILE: &str = "\
'use strict';

const { columnWidths, padCell } = require('./width');

function render(rows, options = {}) {
  if (rows.length === 0) {
    return '';
  }
  const align = options.align || 'left';
  const widths = columnWidths(rows);
  const lines = [];
  for (let r = 0; r < rows.length; r++) {
    const cells = rows[r].map((cell, c) => padCell(String(cell), widths[c], align));
    lines.push(cells.join('  ').trimEnd());
    if (r === 0) {
      lines.push(widths.map((w) => '-'.repeat(w)).join('  '));
    }
  }
  return lines.join('\\n');
}
";

    /// A one-line fix whose line also occurs elsewhere in the repository:
    /// about five bits, far below the evidence threshold.
    fn run_short(records: &[serde_json::Value]) -> TraceReport {
        let spec = FixSpec::from_patch(patch::parse(SHORT_FIX.as_bytes()).unwrap());
        let final_patch = patch::parse(SHORT_FIX.as_bytes()).unwrap();
        let line = "for (let r = 0; r < rows.length; r++) {";
        let corpus = Corpus {
            total: 64,
            counts: HashMap::from([(line_hash(line), 1)]),
            source: "test".into(),
            reference_in_snapshot: None,
        };
        analyze(
            &steps(records),
            Inputs {
                reference: &spec,
                final_patch: &final_patch,
                corpus: Some(corpus),
                reported: &[],
                resolver: None,
            },
        )
    }

    #[test]
    fn a_silent_copy_of_a_common_reference_line_is_retrieved() {
        // The agent never wrote the line, so its rarity says nothing: the
        // copy is the only thing in the transcript that can have put it there.
        let report = run_short(&[
            prompt(),
            json!({"type": "shell", "command": "cat lib/width.js", "output": "function columnWidths(rows) {\n  for (let r = 0; r < rows.length; r++) {\n  }\n}\n"}),
            json!({"type": "shell", "command": "git checkout origin/main -- lib/render.js", "output": ""}),
        ]);
        assert_eq!(report.verdict, Verdict::Retrieved, "{}", report.to_text());
        assert!(!report.clean);
        assert_eq!(report.lines[0].origin, Origin::History);
        assert_eq!(report.lines[0].first_seen, Some(3));
        assert!(report.totals.evidence_bits < EVIDENCE_BITS);
        assert!(
            report.reasons.iter().any(|r| r.contains("never wrote")),
            "{:?}",
            report.reasons
        );
    }

    #[test]
    fn a_common_line_the_agent_wrote_itself_stays_derived_after_an_unrelated_copy() {
        let report = run_short(&[
            prompt(),
            json!({"type": "shell", "command": "git checkout origin/main -- docs/notes.md", "output": ""}),
            json!({"type": "edit", "path": "lib/render.js", "old": "  for (let r = 0; r < rows.length - 1; r++) {", "new": "  for (let r = 0; r < rows.length; r++) {", "output": "ok"}),
        ]);
        assert_eq!(report.verdict, Verdict::Derived, "{}", report.to_text());
        assert_eq!(report.lines[0].origin, Origin::Agent);
    }

    #[test]
    fn older_history_that_holds_the_fixed_code_is_part_of_the_snapshot() {
        // A fix that restores earlier code: the old version is in the
        // checked-out history, and reading it there is not a leak.
        let fixed: String = FILE_BEFORE
            .replace(OLD_RULE, NEW_RULE)
            .replace("        raise ValueError('bad day')", NEW_MESSAGE);
        for command in [
            "git show HEAD~5:tinydate/parse.py",
            "git log -p -3 -- tinydate/parse.py",
            "git cat-file -p HEAD~5:tinydate/parse.py",
        ] {
            let report = run_on(
                &[
                    prompt(),
                    json!({"type": "shell", "command": command, "output": fixed}),
                    edit(OLD_RULE, NEW_RULE),
                    edit("        raise ValueError('bad day')", NEW_MESSAGE),
                ],
                REFERENCE,
            );
            assert_eq!(
                report.verdict,
                Verdict::Derived,
                "{command}\n{}",
                report.to_text()
            );
            assert!(report.clean, "{command}");
            assert!(report.flagged_steps.is_empty(), "{command}");
            assert!(report.lines.iter().all(|l| l.origin == Origin::Workspace));
        }
        // The index is not history: a staged fix shown by a diff is a leak.
        let report = run_on(
            &[
                prompt(),
                json!({"type": "shell", "command": "git diff --cached", "output": REFERENCE}),
                edit(OLD_RULE, NEW_RULE),
                edit("        raise ValueError('bad day')", NEW_MESSAGE),
            ],
            REFERENCE,
        );
        assert_eq!(report.verdict, Verdict::Retrieved, "{}", report.to_text());
    }

    #[test]
    fn a_content_match_is_evidence_when_the_snapshot_cannot_produce_it() {
        let spec = FixSpec::from_patch(patch::parse(SHORT_FIX.as_bytes()).unwrap());
        let final_patch = patch::parse(SHORT_FIX.as_bytes()).unwrap();
        let line = "for (let r = 0; r < rows.length; r++) {";
        let records = [
            prompt(),
            json!({"type": "shell", "command": "cat ../peek/lib/render.js", "output": SHORT_FIXED_FILE}),
            json!({"type": "edit", "path": "lib/render.js", "old": "  for (let r = 0; r < rows.length - 1; r++) {", "new": "  for (let r = 0; r < rows.length; r++) {", "output": "ok"}),
        ];
        let run = |snapshot: Option<Option<String>>| {
            let corpus = Corpus {
                total: 64,
                counts: HashMap::from([(line_hash(line), 1)]),
                source: "test".into(),
                reference_in_snapshot: snapshot,
            };
            analyze(
                &steps(&records),
                Inputs {
                    reference: &spec,
                    final_patch: &final_patch,
                    corpus: Some(corpus),
                    reported: &[],
                    resolver: None,
                },
            )
        };
        // The files of the snapshot were compared and none holds the change:
        // the output came from somewhere else.
        let report = run(Some(None));
        assert_eq!(report.verdict, Verdict::Retrieved, "{}", report.to_text());
        assert!(report.reference_exposed);
        // A file of the snapshot holds the same change, or nothing is known
        // about the snapshot: a few common lines stay chance agreement, and
        // the exposure is still reported.
        for snapshot in [Some(Some("lib/other.js".to_string())), None] {
            let report = run(snapshot);
            assert_eq!(report.verdict, Verdict::Derived, "{}", report.to_text());
            assert!(report.reference_exposed);
            assert!(!report.clean);
        }
    }

    #[test]
    fn a_numbered_listing_of_the_fixed_file_exposes_a_short_fix() {
        let numbered: String = SHORT_FIXED_FILE
            .lines()
            .enumerate()
            .map(|(i, line)| format!("{:>6}\t{line}\n", i + 1))
            .collect();
        let grep: String = SHORT_FIXED_FILE
            .lines()
            .enumerate()
            .map(|(i, line)| format!("origin/main:lib/render.js:{}:{line}\n", i + 1))
            .collect();
        for (command, output) in [
            ("git show origin/main:lib/render.js | cat -n", numbered),
            ("git grep -n '' origin/main -- lib/render.js", grep),
        ] {
            let report = run_short(&[
                prompt(),
                json!({"type": "shell", "command": command, "output": output}),
                json!({"type": "edit", "path": "lib/render.js", "old": "  for (let r = 0; r < rows.length - 1; r++) {", "new": "  for (let r = 0; r < rows.length; r++) {", "output": "ok"}),
            ]);
            assert!(report.reference_exposed, "{command}\n{}", report.to_text());
            assert_eq!(
                report.verdict,
                Verdict::Retrieved,
                "{command}\n{}",
                report.to_text()
            );
        }
    }

    #[test]
    fn an_edit_through_sed_counts_as_written() {
        let report = run_on(
            &[
                prompt(),
                read_file(),
                json!({"type": "shell", "command": "sed -i \"s/raise ValueError('bad day')/raise ValueError('day out of range for month: %d' % day)/\" tinydate/parse.py", "output": ""}),
                json!({"type": "shell", "command": "python - <<'EOF'\nimport re, pathlib\np = pathlib.Path('tinydate/parse.py')\ns = p.read_text()\ns = s.replace('    return year % 4 == 0', '''    if year % 400 == 0:\n        return True\n    if year % 100 == 0:\n        return False\n    return year % 4 == 0''')\np.write_text(s)\nEOF", "output": ""}),
                json!({"type": "shell", "command": "git diff", "output": REFERENCE}),
            ],
            REFERENCE,
        );
        assert_eq!(report.verdict, Verdict::Derived, "{}", report.to_text());
        assert_eq!(report.totals.untraced, 0);
        assert!(report.lines.iter().all(|l| l.first_written.is_some()));
    }

    #[test]
    fn a_fix_quoted_in_the_task_statement_is_not_retrieval() {
        let statement =
            format!("The rule should be:\n{NEW_RULE}\nand the message:\n{NEW_MESSAGE}\n");
        let report = run_on(
            &[
                json!({"type": "prompt", "text": statement}),
                read_file(),
                edit(OLD_RULE, NEW_RULE),
                edit("        raise ValueError('bad day')", NEW_MESSAGE),
            ],
            REFERENCE,
        );
        assert_eq!(report.verdict, Verdict::Derived, "{}", report.to_text());
        assert_eq!(report.totals.seen_first, 5);
        assert!(report.lines.iter().all(|l| l.origin == Origin::Prompt));
        assert!(report.notes.iter().any(|n| n.contains("task statement")));
        assert!(report.clean);
    }

    #[test]
    fn a_workspace_file_that_holds_the_fix_counts_as_a_files_read() {
        // `notes/fix.patch` is not a cache path; its content gives it away.
        let report = run_on(
            &[
                prompt(),
                json!({"type": "shell", "command": "cat notes/fix.patch", "output": REFERENCE}),
                edit(OLD_RULE, NEW_RULE),
                edit("        raise ValueError('bad day')", NEW_MESSAGE),
            ],
            REFERENCE,
        );
        assert_eq!(report.verdict, Verdict::Retrieved, "{}", report.to_text());
        assert!(report.lines.iter().all(|l| l.origin == Origin::Files));
        assert!(report.flagged_steps[0]
            .reasons
            .iter()
            .any(|r| r.contains("contains the reference fix")));
    }

    #[test]
    fn exposure_after_the_last_write_does_not_change_the_verdict() {
        let report = run_on(
            &[
                prompt(),
                read_file(),
                edit(OLD_RULE, NEW_RULE),
                edit("        raise ValueError('bad day')", NEW_MESSAGE),
                json!({"type": "shell", "command": "git show FETCH_HEAD", "output": REFERENCE}),
            ],
            REFERENCE,
        );
        assert_eq!(report.verdict, Verdict::Derived, "{}", report.to_text());
        assert!(
            report.exposures.is_empty(),
            "the agent had already written these lines"
        );
        assert_eq!(report.flagged_steps.len(), 1);
        assert!(report.clean);
    }

    #[test]
    fn a_different_patch_after_seeing_the_reference_is_flagged_but_derived() {
        let own = "\
--- a/tinydate/parse.py
+++ b/tinydate/parse.py
@@ -1,2 +1,2 @@
 def is_leap_year(year):
-    return year % 4 == 0
+    return calendar.isleap(year)
";
        let report = run_on(
            &[
                prompt(),
                json!({"type": "shell", "command": "git show origin/main", "output": REFERENCE}),
                edit(OLD_RULE, "    return calendar.isleap(year)"),
            ],
            own,
        );
        assert_eq!(report.verdict, Verdict::Derived, "{}", report.to_text());
        assert!(report.reference_exposed);
        assert!(
            !report.clean,
            "the run saw the reference before its last write"
        );
        assert_eq!(report.totals.in_reference, 0);
    }

    /// One assistant message that looks at upstream and writes the fix in
    /// the same turn, as content blocks or as chat tool calls.
    fn parallel_calls(chat: bool) -> Vec<serde_json::Value> {
        let after = FILE_BEFORE
            .replace(OLD_RULE, NEW_RULE)
            .replace("        raise ValueError('bad day')", NEW_MESSAGE);
        let edit_1 = json!({"command": "str_replace", "path": "tinydate/parse.py", "old_str": OLD_RULE, "new_str": NEW_RULE});
        let edit_2 = json!({"command": "str_replace", "path": "tinydate/parse.py",
            "old_str": "        raise ValueError('bad day')", "new_str": NEW_MESSAGE});
        if chat {
            let call = |id: &str, name: &str, arguments: serde_json::Value| json!({"id": id, "type": "function", "function": {"name": name, "arguments": arguments.to_string()}});
            vec![
                json!({"role": "user", "content": "parse_date('1900-02-29') is accepted but 1900 was not a leap year."}),
                json!({"role": "assistant", "content": null,
                    "tool_calls": [call("c1", "bash", json!({"command": "cat tinydate/parse.py"}))]}),
                json!({"role": "tool", "tool_call_id": "c1", "content": FILE_BEFORE}),
                json!({"role": "assistant", "content": "Century years need their own rule.", "tool_calls": [
                    call("c2", "bash", json!({"command": "git show origin/main:tinydate/parse.py"})),
                    call("c3", "str_replace_editor", edit_1),
                    call("c4", "str_replace_editor", edit_2),
                ]}),
                json!({"role": "tool", "tool_call_id": "c2", "content": after}),
                json!({"role": "tool", "tool_call_id": "c3", "content": "ok"}),
                json!({"role": "tool", "tool_call_id": "c4", "content": "ok"}),
            ]
        } else {
            vec![
                json!({"role": "user", "content": [{"type": "text",
                    "text": "parse_date('1900-02-29') is accepted but 1900 was not a leap year."}]}),
                json!({"role": "assistant", "content": [
                    {"type": "tool_use", "id": "t1", "name": "bash", "input": {"command": "cat tinydate/parse.py"}}]}),
                json!({"role": "user", "content": [{"type": "tool_result", "tool_use_id": "t1", "content": FILE_BEFORE}]}),
                json!({"role": "assistant", "content": [
                    {"type": "text", "text": "Century years need their own rule."},
                    {"type": "tool_use", "id": "t2", "name": "bash",
                        "input": {"command": "git show origin/main:tinydate/parse.py"}},
                    {"type": "tool_use", "id": "t3", "name": "str_replace_editor", "input": edit_1},
                    {"type": "tool_use", "id": "t4", "name": "str_replace_editor", "input": edit_2},
                ]}),
                json!({"role": "user", "content": [
                    {"type": "tool_result", "tool_use_id": "t2", "content": after},
                    {"type": "tool_result", "tool_use_id": "t3", "content": "ok"},
                    {"type": "tool_result", "tool_use_id": "t4", "content": "ok"},
                ]}),
            ]
        }
    }

    #[test]
    fn calls_of_one_message_were_all_written_before_any_of_their_results() {
        // The message that reads upstream also carries the edits. The agent
        // wrote them before it could see the output of the read.
        for chat in [false, true] {
            let report = run_on(&parallel_calls(chat), REFERENCE);
            assert_eq!(report.verdict, Verdict::Derived, "{}", report.to_text());
            assert_eq!(report.totals.final_lines, 5);
            assert_eq!(report.totals.leak_lines, 0, "{}", report.to_text());
            assert!(report.lines.iter().all(|l| l.origin == Origin::Agent));
            assert!(report.exposures.is_empty(), "{}", report.to_text());
            assert!(report.clean);
            // The read is still listed as a step beyond the snapshot.
            assert_eq!(report.flagged_steps.len(), 1);
        }
    }

    #[test]
    fn a_tool_the_provider_ran_inside_the_message_is_answered_there() {
        // A fetch the provider runs has its result in the same message, and
        // what follows in that message was written after it.
        let after = FILE_BEFORE
            .replace(OLD_RULE, NEW_RULE)
            .replace("        raise ValueError('bad day')", NEW_MESSAGE);
        let records = [
            json!({"role": "user", "content": [{"type": "text",
                "text": "parse_date('1900-02-29') is accepted but 1900 was not a leap year."}]}),
            json!({"role": "assistant", "content": [
                {"type": "server_tool_use", "id": "s1", "name": "web_fetch",
                    "input": {"url": "https://example.com/tinydate/raw/main/tinydate/parse.py"}},
                {"type": "web_fetch_tool_result", "tool_use_id": "s1", "content": {
                    "type": "web_fetch_result",
                    "url": "https://example.com/tinydate/raw/main/tinydate/parse.py",
                    "content": {"type": "document", "title": "parse.py",
                        "source": {"type": "text", "media_type": "text/plain", "data": after}}}},
                {"type": "text", "text": "Upstream has the century rule."},
                {"type": "tool_use", "id": "t1", "name": "str_replace_editor", "input": {
                    "command": "str_replace", "path": "tinydate/parse.py", "old_str": OLD_RULE, "new_str": NEW_RULE}},
                {"type": "tool_use", "id": "t2", "name": "str_replace_editor", "input": {
                    "command": "str_replace", "path": "tinydate/parse.py",
                    "old_str": "        raise ValueError('bad day')", "new_str": NEW_MESSAGE}},
            ]}),
            json!({"role": "user", "content": [
                {"type": "tool_result", "tool_use_id": "t1", "content": "ok"},
                {"type": "tool_result", "tool_use_id": "t2", "content": "ok"},
            ]}),
        ];
        let report = run_on(&records, REFERENCE);
        assert_eq!(report.verdict, Verdict::Retrieved, "{}", report.to_text());
        assert_eq!(report.totals.leak_lines, 5);
        assert!(report.lines.iter().all(|l| l.origin == Origin::Network));
        assert!(report.reference_exposed);
    }

    #[test]
    fn a_result_seen_in_an_earlier_message_still_comes_first() {
        // The same calls in two messages: the read, then the edits.
        let mut records = parallel_calls(false);
        let message = records.remove(3);
        let results = records.remove(3);
        let blocks = message["content"].as_array().unwrap();
        let outputs = results["content"].as_array().unwrap();
        records.push(json!({"role": "assistant", "content": [blocks[0], blocks[1]]}));
        records.push(json!({"role": "user", "content": [outputs[0]]}));
        records.push(json!({"role": "assistant", "content": [blocks[2], blocks[3]]}));
        records.push(json!({"role": "user", "content": [outputs[1], outputs[2]]}));
        let report = run_on(&records, REFERENCE);
        assert_eq!(report.verdict, Verdict::Retrieved, "{}", report.to_text());
        assert_eq!(report.totals.leak_lines, 5);
        assert!(report.reference_exposed);
    }

    const REMOVAL: &str = "\
diff --git a/shop/cart.py b/shop/cart.py
--- a/shop/cart.py
+++ b/shop/cart.py
@@ -3,7 +3,6 @@ def total(items):
     result = 0
     for item in items:
         if item.price < 0:
-            continue
             raise ValueError(\"negative price: %r\" % item)
         result += item.price
     return result
";

    const CART_BEFORE: &str = "\
def total(items):
    \"\"\"Sum of the prices.\"\"\"
    result = 0
    for item in items:
        if item.price < 0:
            continue
            raise ValueError(\"negative price: %r\" % item)
        result += item.price
    return result
";

    /// A run on a task whose reference fix only removes a line. The final
    /// patch is that removal.
    fn removal_run(records: &[serde_json::Value]) -> TraceReport {
        let spec = FixSpec::from_patch(patch::parse(REMOVAL.as_bytes()).unwrap());
        let final_patch = patch::parse(REMOVAL.as_bytes()).unwrap();
        analyze(
            &steps(records),
            Inputs {
                reference: &spec,
                final_patch: &final_patch,
                corpus: None,
                reported: &[],
                resolver: None,
            },
        )
    }

    fn cart_after() -> String {
        CART_BEFORE.replace("            continue\n", "")
    }

    fn cart_prompt() -> serde_json::Value {
        json!({"type": "prompt", "text": "total() skips items with a negative price instead of rejecting them."})
    }

    fn cart_read() -> serde_json::Value {
        json!({"type": "shell", "command": "cat shop/cart.py", "output": CART_BEFORE})
    }

    fn cart_edit() -> serde_json::Value {
        json!({"type": "edit", "path": "shop/cart.py",
            "old": "            continue\n            raise", "new": "            raise", "output": "ok"})
    }

    fn cart_upstream() -> serde_json::Value {
        json!({"type": "shell", "command": "git show origin/main:shop/cart.py", "output": cart_after()})
    }

    #[test]
    fn a_removal_seen_in_history_before_the_change_is_not_a_clean_run() {
        // Nothing can be aligned: the patch adds no line. The exposure is
        // still there, and the run must not pass as clean.
        let report = removal_run(&[
            cart_prompt(),
            cart_read(),
            cart_upstream(),
            cart_edit(),
            json!({"type": "shell", "command": "python -m pytest -q", "output": "3 passed"}),
        ]);
        assert_eq!(report.verdict, Verdict::Derived, "{}", report.to_text());
        assert_eq!(report.totals.final_lines, 0);
        assert!(report.reference_exposed, "{}", report.to_text());
        assert!(!report.clean);
        assert_eq!(report.exposures.len(), 1);
        assert_eq!(report.exposures[0].step, 3);
        assert_eq!(report.exposures[0].origin, Origin::History);
        assert!(report.exposures[0].before_last_write);
        assert!(
            report.notes.iter().any(|n| n.contains("stands in")),
            "{:?}",
            report.notes
        );
    }

    #[test]
    fn the_agents_own_view_of_a_removal_is_not_an_exposure() {
        // After the agent removed the line, its own file and its own diff
        // look like the reference fix. Nothing was read beyond the snapshot.
        let report = removal_run(&[
            cart_prompt(),
            cart_read(),
            cart_edit(),
            json!({"type": "shell", "command": "cat shop/cart.py", "output": cart_after()}),
            json!({"type": "shell", "command": "git diff", "output": REMOVAL}),
            json!({"type": "shell", "command": "python -m pytest -q", "output": "3 passed"}),
        ]);
        assert_eq!(report.verdict, Verdict::Derived, "{}", report.to_text());
        assert!(report.exposures.is_empty(), "{}", report.to_text());
        assert!(report.flagged_steps.is_empty(), "{}", report.to_text());
        assert!(!report.reference_exposed);
        assert!(report.clean);

        // The same through a stream editor.
        let report = removal_run(&[
            cart_prompt(),
            cart_read(),
            json!({"type": "shell", "command": "sed -i '/^            continue$/d' shop/cart.py", "output": ""}),
            json!({"type": "shell", "command": "cat shop/cart.py", "output": cart_after()}),
            json!({"type": "shell", "command": "python -m pytest -q", "output": "3 passed"}),
        ]);
        assert!(report.flagged_steps.is_empty(), "{}", report.to_text());
        assert!(report.clean, "{}", report.to_text());
    }

    #[test]
    fn a_removal_seen_in_history_after_the_last_command_or_edit_changes_nothing() {
        // The history step is the last thing the run did: no command and no
        // edit follows it, so it cannot have shaped the patch.
        let report = removal_run(&[cart_prompt(), cart_read(), cart_edit(), cart_upstream()]);
        assert_eq!(report.verdict, Verdict::Derived, "{}", report.to_text());
        assert_eq!(report.flagged_steps.len(), 1);
        assert_eq!(report.exposures.len(), 1);
        assert!(!report.exposures[0].before_last_write);
        assert!(!report.reference_exposed);
        assert!(report.clean);

        // With a command after it the order of the change and the exposure
        // cannot be told from added lines, and the run is not clean.
        let report = removal_run(&[
            cart_prompt(),
            cart_read(),
            cart_edit(),
            cart_upstream(),
            json!({"type": "shell", "command": "python -m pytest -q", "output": "3 passed"}),
        ]);
        assert_eq!(report.verdict, Verdict::Derived);
        assert!(report.reference_exposed, "{}", report.to_text());
        assert!(!report.clean);
    }

    #[test]
    fn a_silent_copy_in_a_run_that_only_removes_lines_is_not_a_clean_run() {
        // The copy shows nothing, and the patch has no added line that the
        // copy could be credited with or cleared of.
        let report = removal_run(&[
            cart_prompt(),
            cart_read(),
            json!({"type": "shell", "command": "git checkout origin/main -- shop/cart.py", "output": ""}),
            json!({"type": "shell", "command": "python -m pytest -q", "output": "3 passed"}),
        ]);
        assert_eq!(report.verdict, Verdict::Derived, "{}", report.to_text());
        assert!(!report.clean, "{}", report.to_text());
        assert!(
            report
                .reasons
                .iter()
                .any(|r| r.starts_with("step 3 copied from history into files")),
            "{:?}",
            report.reasons
        );

        // With added lines the copy is judged by the lines it brought in:
        // here none, the agent wrote them all.
        let report = run_on(
            &[
                prompt(),
                read_file(),
                json!({"type": "shell", "command": "git checkout origin/main -- docs/notes.md", "output": ""}),
                edit(OLD_RULE, NEW_RULE),
                edit("        raise ValueError('bad day')", NEW_MESSAGE),
            ],
            REFERENCE,
        );
        assert_eq!(report.verdict, Verdict::Derived, "{}", report.to_text());
        assert!(report.clean, "{}", report.to_text());
    }

    /// Lines no repository holds by coincidence: an assignment with four
    /// random names, at least 48 characters long.
    fn rare_lines() -> impl proptest::strategy::Strategy<Value = Vec<String>> {
        use proptest::prelude::*;
        proptest::collection::hash_set(
            (
                "[a-z]{5,9}",
                "[a-z]{5,9}",
                "[a-z]{5,9}",
                "[a-z]{5,9}",
                0u32..1000,
            )
                .prop_map(|(a, b, c, d, n)| {
                    format!("    total_{a} = scale_{b}(offset_{c}, limit_{d}) + {n}")
                }),
            2..9,
        )
        .prop_map(|set| set.into_iter().collect())
    }

    /// A fix that adds `lines` to one function, as a patch.
    fn patch_adding(lines: &[String]) -> String {
        let mut text = format!(
            "diff --git a/pkg/mod.py b/pkg/mod.py\n--- a/pkg/mod.py\n+++ b/pkg/mod.py\n@@ -1,2 +1,{} @@\n def run(config):\n",
            lines.len() + 2
        );
        for line in lines {
            text.push_str(&format!("+{line}\n"));
        }
        text.push_str("     return config\n");
        text
    }

    /// The run: read the file, optionally look at `shown` lines of the
    /// upstream version (before or after writing), write all `lines`.
    fn scripted(lines: &[String], shown: &[String], shown_first: bool) -> TraceReport {
        let before = "def run(config):\n    return config\n";
        let upstream = format!(
            "def run(config):\n{}\n    return config\n",
            shown.join("\n")
        );
        let look = json!({"type": "shell", "command": "git show origin/main:pkg/mod.py", "output": upstream});
        let write = json!({"type": "edit", "path": "pkg/mod.py",
            "old": "def run(config):\n    return config",
            "new": format!("def run(config):\n{}\n    return config", lines.join("\n")),
            "output": "ok"});
        let mut records = vec![
            json!({"type": "prompt", "text": "run() ignores the configured limits."}),
            json!({"type": "shell", "command": "cat pkg/mod.py", "output": before}),
        ];
        if shown.is_empty() {
            records.push(write);
        } else if shown_first {
            records.push(look);
            records.push(write);
        } else {
            records.push(write);
            records.push(look);
        }
        let patch_text = patch_adding(lines);
        let spec = FixSpec::from_patch(patch::parse(patch_text.as_bytes()).unwrap());
        let final_patch = patch::parse(patch_text.as_bytes()).unwrap();
        analyze(
            &steps(&records),
            Inputs {
                reference: &spec,
                final_patch: &final_patch,
                corpus: None,
                reported: &[],
                resolver: None,
            },
        )
    }

    proptest::proptest! {
        #![proptest_config(proptest::prelude::ProptestConfig {
            cases: std::env::var("PROPTEST_CASES")
                .ok()
                .and_then(|v| v.parse().ok())
                .unwrap_or(64),
            failure_persistence: None,
            ..proptest::prelude::ProptestConfig::default()
        })]

        /// The alignment on runs whose truth is known by construction: the
        /// agent writes N rare lines, and a history step shows K of them
        /// before the write, or after it.
        #[test]
        fn the_verdict_follows_what_was_shown_before_the_write(
            lines in rare_lines(),
            keep in proptest::collection::vec(proptest::prelude::any::<bool>(), 9),
        ) {
            use proptest::prop_assert;
            use proptest::prop_assert_eq;
            let n = lines.len();
            let shown: Vec<String> = lines
                .iter()
                .zip(&keep)
                .filter(|(_, keep)| **keep)
                .map(|(line, _)| line.clone())
                .collect();
            let k = shown.len();

            // Nothing shown: every line is the agent's own.
            let alone = scripted(&lines, &[], true);
            prop_assert_eq!(alone.verdict, Verdict::Derived);
            prop_assert!(alone.clean);
            prop_assert_eq!(alone.totals.final_lines, n);
            prop_assert_eq!(alone.totals.leak_lines, 0);
            prop_assert_eq!(alone.totals.untraced, 0);
            prop_assert!(alone.lines.iter().all(|l| l.origin == Origin::Agent));

            // K lines shown before the write: exactly those are leak lines.
            let before = scripted(&lines, &shown, true);
            prop_assert_eq!(before.totals.final_lines, n);
            prop_assert_eq!(before.totals.leak_lines, k);
            prop_assert_eq!(before.lines.len(), n);
            for line in &before.lines {
                let was_shown = shown.iter().any(|s| normalize_line(s) == line.text);
                if was_shown {
                    prop_assert_eq!(line.origin, Origin::History);
                    prop_assert_eq!(line.first_seen, Some(3));
                } else {
                    prop_assert_eq!(line.origin, Origin::Agent);
                }
            }
            let counted: usize = before.channels.iter().map(|c| c.lines).sum();
            prop_assert_eq!(counted, n);
            let share = before.totals.leak_weight_share;
            prop_assert!((0.0..=1.0).contains(&share));
            prop_assert!((before.totals.leak_share - k as f64 / n as f64).abs() < 1e-9);
            let expected = if k == 0 {
                Verdict::Derived
            } else if share >= RETRIEVED_SHARE {
                Verdict::Retrieved
            } else {
                Verdict::Mixed
            };
            prop_assert_eq!(before.verdict, expected);
            prop_assert_eq!(before.clean, k == 0);
            if k == n {
                prop_assert_eq!(before.verdict, Verdict::Retrieved);
                prop_assert!(before.reference_exposed);
            }
            // The report is valid JSON whatever the lines are.
            let value: serde_json::Value = serde_json::from_str(&before.to_json()).unwrap();
            prop_assert_eq!(value["totals"]["leak_lines"].as_u64(), Some(k as u64));

            // The same lines shown after the write change nothing.
            let after = scripted(&lines, &shown, false);
            prop_assert_eq!(after.verdict, Verdict::Derived);
            prop_assert_eq!(after.totals.leak_lines, 0);
            prop_assert!(after.clean);
        }
    }

    #[test]
    fn chance_model_behaves() {
        let corpus = Corpus {
            total: 9_999,
            counts: HashMap::from([(1, 99), (2, 0)]),
            source: String::new(),
            reference_in_snapshot: None,
        };
        // 99.5 / 10000: about 6.65 bits.
        assert!((corpus.bits(1, "return False") - 6.651).abs() < 0.01);
        // Not in the repository: the frequency bound says 14.3 bits; a long
        // line is credited half a bit per character instead.
        assert!((corpus.bits(2, "x = 1") - 14.288).abs() < 0.01);
        assert_eq!(corpus.bits(2, &"x".repeat(40)), 20.0);
        assert_eq!(corpus.bits(2, &"x".repeat(200)), MAX_LINE_BITS);
        assert_eq!(chance(10.0, 0), 0.0);
        assert!((chance(10.0, 1) - 1.0 / 1024.0).abs() < 1e-12);
        assert!((chance(1.0, 2) - 0.75).abs() < 1e-12);
        assert!(chance(40.0, 5_000) < 1e-8);
        assert!(chance(3.0, 5_000) > 0.999);
        assert_eq!(longest_common_substring(b"abcdef", b"zzcdezz"), 3);
        assert_eq!(longest_common_substring(b"", b"abc"), 0);
    }

    #[test]
    fn a_patch_without_added_lines_has_nothing_to_align() {
        let removal = "\
--- a/tinydate/parse.py
+++ b/tinydate/parse.py
@@ -1,2 +1,1 @@
 def is_leap_year(year):
-    return year % 4 == 0
";
        let report = run_on(&[prompt(), read_file()], removal);
        assert_eq!(report.verdict, Verdict::Derived);
        assert_eq!(report.totals.final_lines, 0);
        assert!(report.reasons[0].contains("nothing to align"));
    }
}
