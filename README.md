# no-peeking

Deterministic answer-leakage auditing for coding benchmarks: finds every place
the reference fix is reachable inside a task workspace, with evidence a
reviewer can check by hand.

Status: `audit` (four channels: git object stores, files on disk including
package archives, dates, hidden tests) and `trace` (command classification
and provenance alignment of the final patch) are implemented and tested.
`seal` is in progress; see docs/DESIGN.md for the design.

## Build

    cargo build --release

Requires stable Rust and `git` on PATH.

## Use

    no-peeking audit --workspace DIR (--fix PATCH | --fix-commit SHA) [--cutoff DATE] [--format text|json|sarif]
    no-peeking trace --transcript FILE --fix PATCH --final-patch PATCH [--format text|json]

Exit code 0 when clean, 1 when there are findings, 2 on usage or internal errors.

## Test

    cargo test
    cargo run --release -- bench envs
