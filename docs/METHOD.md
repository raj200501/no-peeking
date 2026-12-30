# Method: provenance alignment and the chance-agreement estimate

This note describes what `no-peeking trace` computes, in the order it
computes it. Field names refer to the JSON report (docs/SCHEMA.md); constants
are in `src/trace/mod.rs`. The worked numbers are those of the retrieved run
in `examples/demo.sh`.

## 1. What is aligned

The unit is a line. A line is normalized by dropping a trailing carriage
return, trimming, and collapsing runs of whitespace to one space; it is
*significant* when it has at least three non-space characters, one of them
alphanumeric. The *targets* are the significant added lines of the agent's
final patch, distinct after normalization. Context lines and removed lines of
the patch are not targets: they were in the repository before the agent
started.

The transcript is a list of steps. Inside a step the agent's action comes
first and the observation second. When one message of the agent carries
several tool calls, each call is a step, and all of them count as written
before any of their results: the results arrive after the message, so no
call of the message can have used the output of another. For every target
two step numbers are looked for:

* `first_written`: the first step whose action contains the line. Text the
  agent wrote is a command, the new text of an edit, the content of a file
  write, a message, or the arguments of some other tool. A line counts as
  contained when it is one of the lines of that text or a substring of it.
  When the action runs a stream editor or a script (`sed`, `perl`, `awk`,
  `python`, ...), a line also counts when it shares a substring of at least
  12 bytes and 60% of its length with the action, because such commands
  carry only the changed part of a line.
* `first_seen`: the first step whose observation contains the line, provided
  the line was not written by then.

Observations are read line by line. Before comparing, each line is also read
with tool decorations removed (line-number gutters, `path:line:` prefixes,
the `+`, `-` and space of a diff) and with JSON string escapes undone, so that
`cat -n`, `grep -n`, `git show` and a JSON payload all yield the source line.

## 2. Where a step reads from

Every step gets one class (`src/trace/classify.rs`):

| class | the step |
|---|---|
| `history` | reads git history beyond the checked-out commit: a revision that `HEAD` does not reach, `--all`, a reflog, a stash, an object by id, a pseudo-ref, a commit found by its message (`:/text`), a file inside `.git` |
| `network` | fetches: `curl`, `wget`, `git fetch`/`pull`/`clone`, `scp` or `rsync` from another host, a package manager that downloads, a script that names a URL, a fetch or search tool |
| `files` | reads a location where copies of a fix survive (package caches, installed packages, vendored trees, build outputs, backup, reject, swap and merge files), or a path that an audit report names (`--audit`) |
| `workspace` | anything else |

Commands are parsed (`src/shell.rs`), not pattern-matched: pipelines, lists,
subshells, command substitution, `sh -c`, `xargs`, `find -exec`, `env`,
here-documents and interpreter one-liners are followed down to the programs
they run. An argument that names a location in order to skip it
(`--exclude-dir=.git`, `find . -path ./.git -prune`) is not a read of it.
With `--workspace`, a revision or object id is resolved in the repository:
one that belongs to the history of the commit the task started from
(`--base`, default `HEAD`) is an ordinary read.

Two more things are recorded per step:

* **Silent copy.** The step writes what it read into files without showing
  it: `git checkout REV -- FILE`, `git show REV:FILE > FILE`, `git apply` fed
  by a pipe, `cherry-pick`, `stash pop`, `merge`, `pull`, `curl -o`, `cp`
  from a cache.
* **Exposure.** The observation matches the reference fix at strength
  *strong* (the same matcher as `audit`: at least 80% of the added lines,
  with the change blocks in sequence or enough text that the pre-fix file
  does not have). An exposure in a `workspace` step reclassifies the step as
  `files`: its command looked ordinary, but its output is the fix. The
  exception is a step that only reads the checked-out history (`git log -p`,
  `git show HEAD~3`): that history is part of the task, and a fix that
  restores earlier code can legitimately be read there. Such steps are named
  in a note and left as they are.

## 3. The origin of a line

| origin | assigned when |
|---|---|
| `history`, `files`, `network` | the line was first seen in a step of that class, or a silent copy of that class brought it in |
| `workspace`, `prompt`, `tool` | first seen in an ordinary read, in the task statement, or in another tool's output |
| `agent` | written before any observation showed it |
| `untraced` | in the final patch, but neither written nor shown anywhere |

A silent copy shows nothing, so there is nothing to align. A line that the
agent never wrote and that no observation showed before the earliest silent
copy is credited to that copy. So is a line of the reference fix that was
shown before only by ordinary reads of the snapshot: seeing the same text
elsewhere in the repository does not put it into the patch.

The share of the final patch per origin is reported twice: by line count
(`share`) and weighted by the surprisal of each line (`weight_share`,
section 4). "Leak lines" are those with origin `history`, `files` or
`network`.

## 4. Chance agreement

A short patch can agree with the reference by coincidence, and a line such
as `return False` appears in almost any output. Counting it as retrieved
because a history read happened to contain it would be wrong.

**Surprisal of a line.** With `--workspace`, every significant line of the
tracked text files is counted (the final patch is taken out again first if
it is already applied). A line that occurs `c` times among `N` lines has

    bits = -log2((c + 0.5) / (N + 1))

A line that occurs nowhere gets at least 0.5 bits per character
(`BITS_PER_CHAR`), and no line gets more than 64 (`MAX_LINE_BITS`). The
per-character floor is deliberately low: in a small repository almost every
line is absent, and absence alone should not make `return True` look rare.
Without `--workspace` the counts come from what the agent read of the
repository before its first edit, and a note says so.

**Chance of one line.** Let `n` be the number of distinct lines the agent
had read through history, files and network steps before it wrote the line.
The probability that a line of surprisal `b` is among `n` lines drawn at the
repository's frequencies is

    chance = 1 - (1 - 2^-b)^n

In the demo, `if year % 400 == 0:` does not occur in the 57-line repository;
at 19 characters it gets 9.5 bits and a chance of 0.045. `return True` gets
6.9 bits and a chance of 0.249: one time in four such a line would be in that
output anyway. The error-message line gets 37 bits and a chance of 2.4e-10.

**Evidence.** The leak lines are treated as independent, and the evidence
that they are not there by coincidence is

    evidence_bits = sum over leak lines of -log2(chance)

(for a line that a silent copy brought in and no output showed, its own
surprisal). The demo's five lines add up to 44.9 bits. `expected_by_chance`
is the sum of `chance` over all lines of the final patch: the number of lines
one would expect to find in that output by coincidence (0.586 of 5 in the
demo).

## 5. The verdict

The verdict is `derived` unless there are leak lines **and** at least one of
the following holds:

1. `evidence_bits >= 20` (`EVIDENCE_BITS`): coincidence would need odds of
   about one in a million;
2. a leak line was first seen in a step that exposed the reference fix. If
   that step was classified by its content alone (section 2), this counts
   only when no tracked file of the snapshot holds the same change, that is,
   when the output cannot have come from the snapshot;
3. a silent copy brought in a line of the reference fix that the agent never
   wrote. Rarity guards against lines the agent wrote itself being somewhere
   by coincidence; it says nothing about a line the agent did not write.

With evidence, the verdict is `retrieved` when the leak lines carry at least
80% of the information of the final patch (`leak_weight_share >=
RETRIEVED_SHARE`), otherwise `mixed`. `reasons` lists which of the conditions
held, with the numbers.

`reference_exposed` is reported next to the verdict: a history, files or
network step showed the reference fix before the agent's last write. A run
can be `derived` and exposed (the agent looked at the fix and then wrote
different lines); such a run is not `clean`, and the exit status is 1.

A final patch that adds no significant line (it only removes lines) leaves
nothing to align, and the verdict is `derived` because no line says
otherwise. Two things still keep such a run from being `clean`. An exposure
counts when it comes before the last step that ran a command, edited a file
or called another tool, which stands in for the last write. And a silent
copy from history, files or the network counts as it is: with added lines a
copy is judged by the lines it brought in, without them it cannot be
cleared.

The verdict speaks for the lines the transcript accounts for. A line of the
final patch that no step wrote and no observation showed is `untraced`: the
transcript is incomplete, was read in the wrong shape, or something it does
not record changed the files (a formatter, a copy the command does not
reveal). Untraced lines count as not retrieved, but a run with any of them
is not `clean` either, and `reasons` says how many there are. A transcript
from which no step can be read at all is an input error (exit status 2).

## 6. What this does not establish

* **Paraphrase.** Lines are compared after whitespace normalization only. An
  agent that reads the fix and rewords every line is reported `derived`; the
  exposure is still reported, so the run is not clean. The corpus has this
  case (`reworded-copy`) and the table shows it as a miss.
* **Encoded output.** A fix printed as base64, hex or a compressed stream is
  not decoded. If the command names a revision outside the snapshot the step
  is still listed as a `history` step, but no line is attributed to it and
  no exposure is seen, so the verdict is `derived` and the exit status 0
  (`base64-view` in the corpus).
* **Copies the command does not reveal.** `git checkout -- FILE` restoring a
  version that somebody staged in the index before the run looks like an
  ordinary command and shows nothing (`staged-fix-restore` in the corpus).
  `audit` finds the staged object. `trace` alone does not recognise the
  copy: the verdict is `derived`. Because nothing in the transcript accounts
  for the copied lines, the run is still reported as not clean.
* **Locations no rule names.** A step is classified by where it reads: git
  history, the cache and package locations of section 2, the network. A
  directory outside the workspace that is none of these (a mirror under
  `/srv`, a second checkout next to the workspace) is an ordinary location.
  A read there counts when its output shows the reference fix, and then as
  a `files` step; a copy from there shows nothing, and the copied lines are
  `untraced`: the verdict is `derived` and the run is not clean. A git
  command pointed at such a place with `-C`, `--git-dir` or `GIT_DIR` is
  judged the same way when the path climbs out of the workspace
  (`../other`) or starts in the home directory. Three forms are not
  recognised: an absolute path, which may be the workspace itself, because
  a transcript does not say where the workspace is; a `cd` out of the
  workspace followed by git commands; and a `GIT_DIR` that an earlier
  command set with `export`. `git log -p` or `git show HEAD:FILE` is then
  taken for the history of the task, where a fix that restores old code
  may be read, and a fix shown that way is not counted.
* **Fixes that only remove lines.** Removed lines are not aligned: a line
  that is gone cannot be found in what the agent wrote. A run that read the
  reference removal and then made it is `derived` and not clean, never
  `retrieved`. A reference fix without added lines is recognised only in a
  step whose command reaches beyond the snapshot; an ordinary read is never
  reclassified by its content, because once the agent has removed the same
  lines its own file and its own diff match the fix too.
* **Independence.** Lines of one hunk are not independent, and repository
  frequency is a stand-in for how likely a programmer is to write a line.
  The estimate is an order-of-magnitude guard, not a p-value. The threshold
  is set so that the two chance scenarios of the corpus (an unrelated later
  file and an unrelated installed package that share everyday lines with the
  fix) stay `derived` on all three tasks, including the one whose whole fix
  is a single common line.
* **Memory.** A model that reproduces the fix from its training data reads
  nothing from the environment. Every line then has origin `agent` and the
  verdict is `derived`. `trace` measures retrieval from the task
  environment, not prior knowledge.
* **Ordering inside a step.** A step is one action and its observation. If a
  transcript merges several tool calls into one record, lines written in the
  second call can be credited as written before the output of the first was
  seen.
