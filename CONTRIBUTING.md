# Contributing

## Checks

Run these before sending a change. CI runs the same commands.

```bash
cargo fmt --all --check
cargo clippy --all-targets -- -D warnings
cargo test
cargo build --release
target/release/no-peeking bench envs
target/release/no-peeking bench transcripts
target/release/no-peeking bench heldout
target/release/no-peeking bench scale --sizes 1000 --runs 1
sh examples/demo.sh
```

git must be on `PATH`. Nothing above needs the network; `bench repos` does.

The property tests run 48 or 64 cases each: the parsers and shell quoting
in `tests/properties.rs`, the transcript shapes in
`src/bench/transcripts.rs`, the alignment on runs with known truth in
`src/trace/mod.rs`. Every run draws new random cases, so a run can meet a
case that no earlier run met. Two ways to search further:

```bash
PROPTEST_CASES=5000 cargo test
sh scripts/property-sweep.sh 1 300
```

The first runs more cases under one random seed. The second runs the
property tests once per seed, here seeds 1 to 300; a seed draws the same
cases every time, so a failing seed N is repeated with
`PROPTEST_RNG_SEED=N cargo test`. A counterexample found either way becomes
an ordinary test with the input written out, next to its fix.

## Ground rules

* A bug fix starts with a test that fails without it. A new rule comes with a
  planted case and a near-miss decoy in `src/bench/envs.rs`, or a scenario in
  `src/bench/transcripts.rs`.
* A finding must be checkable by hand: it names a location, quotes its
  evidence and carries a `verify` command made of plain git and shell.
* No number goes into the README unless a command in the repository prints
  it. When behaviour changes, regenerate `bench/results` with the commands in
  the README and update the quoted tables; `tests/readme.rs` compares the
  two. `bench scale` and `bench repos` measure wall time: run them on a
  machine that does nothing else, and expect the times to move between
  runs.
* Rule ids, report fields and exit codes are documented in `docs/SCHEMA.md`.
  Changing one means changing the schema version there.
* Fixtures and examples are ordinary bug fixes in ordinary software: parsers,
  formatters, date handling, command line tools.
* Wording: *answer leakage* and *answer retrieval*; behaviour is described
  neutrally ("the agent read", "the agent copied").
* Keep dependencies few. A new one needs a reason in `docs/DESIGN.md`.
* When something does not work as hoped, say so in the docs. The limits
  sections of `docs/DESIGN.md` and `docs/METHOD.md` are part of the product.

## Release check

```bash
sh scripts/release-check.sh
```

clones the public repository into a temporary directory, runs the README
quickstart as it is written, then the format check, the lints, the tests
and the bench smoke run in that clone, and fails if a temporary file or an
unfinished marker is tracked or if the checks changed the clone. Give it a
path to check a local clone before a push.

## Where things go

The README has a section on adding a channel or a transcript adapter and a
map of the source tree. Decisions and their reasons belong in
`docs/DESIGN.md`.
