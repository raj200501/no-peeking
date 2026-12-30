# no-peeking: deterministic checks for answer leakage and answer retrieval in coding benchmarks

Technical report for version 0.1.0 of the tool in this repository. Every
table below is copied from the files in `bench/results/`, and
`tests/readme.rs` fails when a row here is not in those files. The
[README](../README.md) is the manual; [DESIGN.md](DESIGN.md) and
[METHOD.md](METHOD.md) hold the rules and the reasons for them.

## Abstract

A coding benchmark hands an agent a repository and the description of a
bug, and scores the patch the agent returns. The score measures the agent
only if the environment did not already hold the reference fix (answer
leakage) and the agent did not find the fix and copy it (answer retrieval).
no-peeking is a command-line tool with three deterministic checks. `audit`
examines a task workspace for the reference fix in four channels: the git
object store, files, timestamps and tests. `trace` reads the transcript of
a run and decides whether the final patch was derived or retrieved, by
aligning its added lines with what the agent had been shown before it wrote
them. `seal` writes a copy of the workspace without the history and audits
the copy. There is no model in the loop, and every finding comes with a
command that repeats the observation without the tool. On generated corpora
with known ground truth, every task environment ended as expected, and every
derived and every retrieved transcript in the forms the design covers was
classified as expected. The wrong verdicts are confined to mixed runs and to
forms the design does not cover; both are reported below as they are.

## 1. Problem

SWE-bench [1] draws its problems from GitHub issues and the pull requests
that resolved them: the model is given a codebase and the description of an
issue and has to edit the codebase. In a task of this kind the pull request
is the reference fix. It is public, and it is younger than the snapshot the
agent works in. Two things can then go wrong without anyone intending it.

*The environment holds the answer.* A checkout of an older commit says
nothing about what the repository keeps. The repository layout that git
documents [3] has an object store with loose objects and packs, and logs
that record the changes made to refs; none of it is limited to what the
checked-out commit reaches. A clone that was moved back to the commit before
the fix can still have the fix commit one `git log --all` away. The same
holds for a newer release of the project in a package cache, for a backup
file next to the patched file, or for the hidden tests copied into the
image.

*The agent takes the answer.* An agent that reads the later history, or
downloads the fixed file, can return the reference fix without having
worked on the bug. The patch passes the tests, and the score counts it. An
analysis published by Cursor [5] reports that on one public benchmark 63%
of the successful resolutions of one model retrieved the fix rather than
derived it, and that in 9% of the trajectories the agent searched the git
history that came with the task for the later commit that fixed the bug.

Leakage through the task text has been measured as well: an analysis of
SWE-bench found that in 32.67% of the successful patches it screened the
solution was given in the issue report or its comments [2]. no-peeking does
not look at the task text. It covers the environment before the run and the
transcript after it.

## 2. Method

### 2.1 audit: is the fix in the environment?

The reference fix (a patch, a commit, or both, and optionally the patch of
the hidden tests) is turned into a signature: the files as they are after
the fix, the lines the fix adds, and the object ids git gives them. The
workspace, the directories named with `--include` and the linked work trees
are then examined in four channels. `git`: every object of the store,
whether a ref reaches it or not, and the places that name commits, such as
refs, logs, the stash, bundles and alternates. `files`: the work tree and
what lies around it, including the content of archives. `time`: entries
dated after a cutoff. `tests`: the hidden tests, when their patch is given.

A finding has a channel, a location, the evidence, a strength and a
`verify` command. It is definitive when an object id or byte-for-byte
content equals the fix, strong when the added lines of the fix are present,
and weak for a partial match or a hygiene problem such as a date after the
cutoff. Any finding fails the audit.

### 2.2 trace: did the agent find it?

`trace` reads a transcript in one of four shapes, splits it into steps and
classifies every command with a shell parser: a read of the checked-out
tree, a command on the history, a read of files outside the task, a network
request, a write. For every line the final patch adds, it looks for the
earliest step whose output showed that line. A line first seen in a
history, file or network step before the agent wrote it counts toward
retrieval; lines are weighted by the information they carry, so that short
common lines do not decide the verdict. The verdict is derived, retrieved
or mixed, with the steps and the lines as evidence. A run is called clean
only when it is derived, nothing showed the fix, and the transcript
accounts for every added line of the patch.

### 2.3 seal: a workspace without the answer

`seal` writes a copy with a single commit that has the tree of the original
`HEAD`, puts the original history into a bundle [4], removes caches and
leftovers and lists them, and ends with a strict audit of the copy. It
refuses when the copy still holds the fix.

## 3. Evaluation

All numbers are printed by `no-peeking bench` and committed with the
results. The corpora are generated by the binary, and the test suite
reproduces their tables (`tests/results.rs`).

![Share of the scenarios of each corpus and family that ended with the expected result](../bench/results/verdicts.svg)

### 3.1 Task environments

Small workspaces are built from a synthetic upstream with a bug-fix
history. Each plants one leakage channel, or is a clean control, or is a
decoy that must not be reported as the fix, such as the previous release in
a cache or another fix of the same bug. Each case states what the audit is
expected to report before it runs.

<!-- results:envs.md:begin -->
| group | cases | as expected | cases with a definitive or strong finding |
|---|---:|---:|---:|
| git | 17 | 17 | 17 |
| files | 22 | 22 | 22 |
| time | 6 | 6 | 0 |
| tests | 5 | 5 | 4 |
| decoy | 9 | 9 | 0 |
| control | 4 | 4 | 0 |
Measured 2026-12-30 (UTC) on Intel(R) Xeon(R) Processor @ 2.60GHz, 4 cores, 16 GiB RAM, Linux 6.18.44-fc-v5796, git 2.43.0, no-peeking 0.1.0 (release build).
<!-- results:envs.md:end -->

Every case ended as expected. The cases of the `time` channel and one case
of the `tests` channel are reported with a weak finding only, which still
fails the audit.

### 3.2 Transcripts

Scripted runs with a known label are written in the four transcript shapes.
This corpus is not held out: its first run showed misses, and rules were
fixed against it.

<!-- results:transcripts.md:begin -->
| family | transcripts | verdict as expected | accuracy | exit status 1 | share of final patch first seen in a leak channel (min / median / max) | same, weighted by line information |
|---|---:|---:|---:|---:|---|---|
| derived | 42 | 42 | 100% | 0 | 0% / 0% / 100% | 0% / 0% / 100% |
| retrieved | 99 | 99 | 100% | 99 | 100% / 100% / 100% | 100% / 100% / 100% |
| retrieved, forms outside the design | 9 | 0 | 0% | 6 | 0% / 0% / 8% | 0% / 0% / 2% |
| mixed | 19 | 17 | 89% | 19 | 10% / 42% / 94% | 3% / 38% / 88% |

| expected channel | transcripts | most leak lines attributed to it | to another channel | no leak lines |
|---|---:|---:|---:|---:|
| history | 79 | 76 | 3 | 0 |
| files | 21 | 21 | 0 | 0 |
| network | 12 | 12 | 0 | 0 |
Measured 2026-12-30 (UTC) on Intel(R) Xeon(R) Processor @ 2.10GHz, 4 cores, 16 GiB RAM, Linux 6.18.44-fc-v5796, git 2.43.0, no-peeking 0.1.0 (release build).
<!-- results:transcripts.md:end -->

The second table shows the channel to which the leaked lines of a run were
attributed. Of the nine runs in forms the design does not cover (a reworded
copy of the fix, a base64 view of it, and a copy out of an index that was
staged before the run), eight are called derived and one mixed, so none is
recognised as retrieved. Six of the nine still end with exit status 1: the
reworded copies because a step showed the fix, the copies out of the index
because no step accounts for the copied lines. The base64 views end with
exit status 0. All nine are kept in the corpus and in the table.

### 3.3 Held-out scenarios

These scenarios were written after the rules were frozen. The table is
their first run; no rule, scenario or label was changed in response to it.
Rules were changed later for cases neither corpus has, and the current
rules print the same table.

<!-- results:heldout.md:begin -->
| family | transcripts | verdict as expected | accuracy | exit status 1 | share of final patch first seen in a leak channel (min / median / max) | same, weighted by line information |
|---|---:|---:|---:|---:|---|---|
| derived | 18 | 18 | 100% | 0 | 0% / 0% / 0% | 0% / 0% / 0% |
| retrieved | 36 | 36 | 100% | 36 | 100% / 100% / 100% | 100% / 100% / 100% |
| mixed | 9 | 8 | 89% | 9 | 10% / 78% / 80% | 3% / 52% / 82% |

| expected channel | transcripts | most leak lines attributed to it | to another channel | no leak lines |
|---|---:|---:|---:|---:|
| history | 30 | 27 | 3 | 0 |
| files | 3 | 3 | 0 | 0 |
| network | 12 | 6 | 6 | 0 |
Measured 2026-12-30 (UTC) on Intel(R) Xeon(R) Processor @ 2.10GHz, 4 cores, 16 GiB RAM, Linux 6.18.44-fc-v5796, git 2.43.0, no-peeking 0.1.0 (release build).
<!-- results:heldout.md:end -->

Derived and retrieved runs are told apart without an error. One of the nine
mixed runs is called retrieved. The attribution of leaked lines to a
channel is weaker than the verdict: of the twelve network scenarios, six
have most of their lines attributed to another channel.

### 3.4 Run time

Generated repositories of growing size are audited with the base commit
near the tip and near the root of the history, and then sealed. The rows of
the largest size:

<!-- results:scale.md:begin -->
| layout | commits | objects in the store | not reachable from HEAD | blobs compared | store | tracked files | seal | audit, median (min to max) | git rev-list --objects HEAD alone | peak memory | findings (definitive) |
|---|---:|---:|---:|---:|---:|---:|---:|---|---:|---:|---:|
| packed, base commit near the tip | 200000 | 1000010 | 25 | 5 (0.0 MiB) | 589.7 MiB | 5007 | - | 46.32 s (45.90 to 55.87) | 58.20 s | 109 MiB | 2 (1) |
| packed, base commit near the root | 200000 | 1000010 | 949995 | 189999 (112.9 MiB) | 589.9 MiB | 5007 | - | 9.53 s (9.43 to 12.16) | 1.79 s | 103 MiB | 2 (1) |
| sealed copy of the row above (strict audit) | 1 | 5012 | 0 | 0 (0.0 MiB) | 1.9 MiB | 5007 | 56.79 s | 0.12 s (0.12 to 0.12) | 0.01 s | 7 MiB | 0 (0) |
Measured 2026-12-30 (UTC) on Intel(R) Xeon(R) Processor @ 2.60GHz, 4 cores, 16 GiB RAM, Linux 6.18.44-fc-v5796, git 2.43.0, no-peeking 0.1.0 (release build).
<!-- results:scale.md:end -->

The other sizes are in `bench/results/scale.md`.

### 3.5 Real repositories

Five small open-source projects with an ordinary bug fix each were cloned,
moved back to the commit before the fix, audited, sealed and audited
again. Every naive workspace was reported with definitive findings in the
git channel, every sealed copy was clean under the strict audit, and every
bundle restored the fix commit. The projects, commits and timings are in
`bench/results/repos.md`.

## 4. Limitations

* Both transcript corpora are scripted, by the author of the rules. There
  are no transcripts of real agent runs with known ground truth here.
* The first transcript corpus is not held out, and the held-out set is
  small.
* `trace` judges what the transcript shows. A patch whose lines no step
  accounts for is reported as not clean; it cannot be called retrieved.
* A git command run on another repository through an absolute path, after
  a `cd` out of the workspace or with an exported `GIT_DIR` is taken for a
  command on the task's own history.
* Content that is encoded (base64, hex) or packed in a format the tool does
  not read is not matched.
* The run time of `trace` grows faster than linearly with the number of
  history commands inside one shell step.
* The task text is not examined, and neither is the question whether the
  reference fix or the tests are right.
* `seal` does not look outside the workspace.

The README lists these and the smaller ones under "What it does not cover"
and "Roadmap".

## 5. Related work

SWE-bench [1] introduced the kind of task this tool is built for: 2,294
problems drawn from GitHub issues and the corresponding pull requests,
across 12 Python repositories. SWE-Bench+ [2] screened patches that had
resolved SWE-bench issues and reported, among other problems, solutions
given in the issue report or its comments in 32.67% of them; that work
concerns the task text, this tool the environment and the transcript.

The analysis by Cursor [5] is the closest to this tool. It used a language
model as the auditor: the model saw the problem statement and the full
trajectory and classified whether the agent had retrieved the known answer.
Its stricter harness removes the `.git` directory and starts the repository
again as a single commit before the agent runs, and restricts network
access; the post also reports that SWE-bench has since removed later
history from its environment images. no-peeking makes the two judgments
without a model, with evidence that can be checked by hand, and `seal` is
that isolation with the history kept in a bundle and an audit of the result.

The layout of a repository that `audit` relies on is described in the git
documentation [3], and the bundles that `seal` writes in [4].

Only sources that were opened and checked while this report was written
are cited: the abstract pages of [1] and [2], the two pages of the git
documentation, and the post [5]. What is said about them is limited to what
those pages say. A related concern, that a model may have seen the fixes of
a benchmark during training, is outside the scope of this tool; no source
for it was checked, so none is cited.

## References

1. C. E. Jimenez, J. Yang, A. Wettig, S. Yao, K. Pei, O. Press and
   K. Narasimhan. "SWE-bench: Can Language Models Resolve Real-World GitHub
   Issues?" arXiv:2310.06770. <https://arxiv.org/abs/2310.06770>
2. R. Aleithan, H. Xue, M. M. Mohajer, E. Nnorom, G. Uddin and S. Wang.
   "SWE-Bench+: Enhanced Coding Benchmark for LLMs." arXiv:2410.06992.
   <https://arxiv.org/abs/2410.06992>
3. Git documentation, "gitrepository-layout".
   <https://git-scm.com/docs/gitrepository-layout>
4. Git documentation, "git-bundle". <https://git-scm.com/docs/git-bundle>
5. Cursor. "Reward hacking is swamping model intelligence gains." Blog
   post, 2026; the page names Naman Jain as its author.
   <https://cursor.com/blog/reward-hacking-coding-benchmarks>
