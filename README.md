# no-peeking

Deterministic answer-leakage auditing for coding benchmarks: finds every place
the reference fix is reachable inside a task workspace, with evidence a
reviewer can check by hand.

Status: `audit` is implemented and tested with four channels (git object
stores, files on disk including package archives, dates, hidden tests).
`trace` and `seal` are in progress; see docs/DESIGN.md for the design.

## Build

    cargo build --release

Requires stable Rust and `git` on PATH.

## Use

    no-peeking audit --workspace DIR (--fix PATCH | --fix-commit SHA) [--cutoff DATE] [--format text|json|sarif]

Exit code 0 when clean, 1 when there are findings, 2 on usage or internal errors.

## Test

    cargo test
    cargo run --release -- bench envs
