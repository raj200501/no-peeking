# Changelog

## 0.1.0 - 2026-12-30

First version. Not tagged; there are no release binaries yet.

* `audit`: four channels (`git`, `files`, `time`, `tests`) over a task
  workspace, the `--include` directories and linked work trees; findings
  with channel, location, evidence, strength and a `verify` command; text,
  JSON and SARIF output; `--strict` for structure-only checks.
* `trace`: four transcript shapes (native JSONL, chat messages with tool
  calls, content blocks, action/observation trajectories), command
  classification with a shell parser, provenance alignment of added lines,
  a chance-agreement estimate, and the verdicts derived, retrieved and
  mixed.
* `seal`: a single-commit copy with the tree of the original `HEAD`, the
  original history in a bundle, caches and leftovers removed and listed, and
  a strict audit of the result.
* `bench`: generated corpora of task environments and transcripts, a set of
  held-out transcript scenarios written after the trace rules were frozen,
  run time against repository size up to 1,000,010 objects, and a check on
  five real repositories; results are committed under `bench/results`, and
  the test suite fails when the tables of the generated corpora are not
  what the code prints.
* Documentation: `docs/DESIGN.md`, `docs/METHOD.md`, `docs/SCHEMA.md`.
* Checks: `scripts/release-check.sh` runs the README quickstart, the format
  check, the lints, the test suite and a bench smoke run on a fresh clone.
  The CI workflow runs the format check, the lints, the tests, the bench
  smoke run and the demo on every push, builds with the oldest supported
  toolchain (Rust 1.75), and builds the static binary and runs the demo
  with it.
